//! Device enumeration and per-device queries.

use super::registry;
use crate::device_info::{BufferRange, DeviceId, DeviceInfo};
use crate::error::{Error, Result};
use cpal::traits::{DeviceTrait, HostTrait};

/// Buffer sizes offered where the host gives no narrower range (WASAPI
/// shared mode accepts any request and runs at its own period anyway).
const BUFFER_FRAMES: BufferRange = BufferRange { min: 16, max: 8192 };

/// A host call's failure as this crate's error.
pub(crate) fn failed(call: &'static str, error: impl std::fmt::Display) -> Error {
    Error::Host {
        call,
        message: error.to_string(),
    }
}

/// One device as the host lists it.
pub(crate) struct Endpoint {
    pub(crate) id: DeviceId,
    pub(crate) uid: String,
    pub(crate) name: String,
    pub(crate) device: cpal::Device,
}

/// The uid of the `nth` device (from 0) called `name`: the name, which is
/// all the hosts give that survives a restart, numbered from the second.
fn uid(name: &str, nth: usize) -> String {
    match nth {
        0 => name.to_owned(),
        n => format!("{name} #{}", n + 1),
    }
}

/// cpal's host for this platform.
fn host() -> cpal::Host {
    #[cfg(windows)]
    super::com::keep();
    cpal::default_host()
}

/// Every device the host lists, then the defaults if the list lacks them
/// (ALSA's `default` is not always a listed name).
pub(crate) fn endpoints() -> Result<Vec<Endpoint>> {
    let host = host();
    let listed = host.devices().map_err(|e| failed("devices", e))?;
    let defaults = [host.default_output_device(), host.default_input_device()];
    let mut found: Vec<Endpoint> = Vec::new();
    for (device, is_default) in listed
        .map(|d| (d, false))
        .chain(defaults.into_iter().flatten().map(|d| (d, true)))
    {
        let Ok(name) = device.name() else { continue };
        let nth = found.iter().filter(|e| e.name == name).count();
        if is_default && nth > 0 {
            continue;
        }
        let uid = uid(&name, nth);
        found.push(Endpoint {
            id: registry::id_of(&uid),
            uid,
            name,
            device,
        });
    }
    Ok(found)
}

/// The listed device with this id.
pub(crate) fn endpoint(id: DeviceId) -> Result<Endpoint> {
    endpoints()?
        .into_iter()
        .find(|e| e.id == id)
        .ok_or(Error::DeviceNotFound(id))
}

/// Every configuration range of one direction.
pub(crate) fn ranges(device: &cpal::Device, input: bool) -> Vec<cpal::SupportedStreamConfigRange> {
    if input {
        device.supported_input_configs().map(Iterator::collect)
    } else {
        device.supported_output_configs().map(Iterator::collect)
    }
    .unwrap_or_default()
}

/// The configuration one direction runs at unless told otherwise, if the
/// device has that direction (and can be asked right now).
pub(crate) fn default_config(
    device: &cpal::Device,
    input: bool,
) -> Option<cpal::SupportedStreamConfig> {
    if input {
        device.default_input_config().ok()
    } else {
        device.default_output_config().ok()
    }
}

/// The rates one direction supports at `channels`, as sorted ranges.
pub(crate) fn rates(device: &cpal::Device, input: bool, channels: u16) -> Vec<(f64, f64)> {
    let mut rates: Vec<(u32, u32)> = ranges(device, input)
        .iter()
        .filter(|r| r.channels() == channels)
        .map(|r| (r.min_sample_rate().0, r.max_sample_rate().0))
        .collect();
    rates.sort_unstable();
    rates.dedup();
    rates
        .into_iter()
        .map(|(lo, hi)| (f64::from(lo), f64::from(hi)))
        .collect()
}

fn buffer_range(config: &cpal::SupportedStreamConfig) -> BufferRange {
    match *config.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => {
            let range = BufferRange {
                min: min.max(BUFFER_FRAMES.min),
                max: max.min(BUFFER_FRAMES.max),
            };
            if range.min <= range.max {
                range
            } else {
                BUFFER_FRAMES
            }
        }
        cpal::SupportedBufferSize::Unknown => BUFFER_FRAMES,
    }
}

/// One device's description (defaults not flagged). A device that cannot
/// be asked right now (ALSA hardware in use) answers as it last did;
/// `None` if it never has.
pub(crate) fn describe(e: &Endpoint) -> Option<DeviceInfo> {
    let output = default_config(&e.device, false);
    let input = default_config(&e.device, true);
    let Some(clock) = output.as_ref().or(input.as_ref()) else {
        return registry::recall(e.id);
    };
    let channels = |c: &Option<cpal::SupportedStreamConfig>| c.as_ref().map_or(0, |c| c.channels());
    let info = DeviceInfo {
        id: e.id,
        uid: e.uid.clone(),
        name: e.name.clone(),
        input_channels: u32::from(channels(&input)),
        output_channels: u32::from(channels(&output)),
        // The hosts do not name channels.
        input_names: vec![String::new(); usize::from(channels(&input))],
        output_names: vec![String::new(); usize::from(channels(&output))],
        nominal_sample_rate: f64::from(clock.sample_rate().0),
        sample_rates: rates(&e.device, output.is_none(), clock.channels()),
        buffer_frames: buffer_range(clock),
        is_default_input: false,
        is_default_output: false,
    };
    registry::remember(&info);
    Some(info)
}

/// The listed device the host calls its default for a direction.
fn default_of(list: &[DeviceInfo], input: bool) -> Option<DeviceId> {
    let host = host();
    let name = if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }?
    .name()
    .ok()?;
    let serves = |d: &&DeviceInfo| {
        let channels = if input {
            d.input_channels
        } else {
            d.output_channels
        };
        channels > 0
    };
    list.iter()
        .filter(serves)
        .find(|d| d.name == name)
        .map(|d| d.id)
}

/// Every device that can be described, with defaults flagged: the listed
/// ones, and any this process has a stream on that the host leaves out
/// of its list meanwhile.
pub fn devices() -> Result<Vec<DeviceInfo>> {
    let mut list: Vec<DeviceInfo> = endpoints()?.iter().filter_map(describe).collect();
    for id in registry::streaming() {
        if !list.iter().any(|d| d.id == id) {
            list.extend(registry::recall(id));
        }
    }
    let (input, output) = (default_of(&list, true), default_of(&list, false));
    for d in &mut list {
        d.is_default_input = Some(d.id) == input;
        d.is_default_output = Some(d.id) == output;
    }
    Ok(list)
}

/// The system default device for a direction.
pub fn default_device(input: bool) -> Result<DeviceId> {
    devices()?
        .iter()
        .find(|d| {
            if input {
                d.is_default_input
            } else {
                d.is_default_output
            }
        })
        .map(|d| d.id)
        .ok_or(Error::NoDefaultDevice { input })
}

/// Whether `id` names a device that is listed, or one this process has a
/// running stream on (a stream reports its own device's loss).
pub fn device_alive(id: DeviceId) -> bool {
    registry::streaming().contains(&id)
        || endpoints().is_ok_and(|list| list.iter().any(|e| e.id == id))
}

/// The names of what is there now, for noticing changes: every device's
/// uid (sorted) and the default input's and output's names.
pub(crate) type Census = (Vec<String>, Option<String>, Option<String>);

pub(crate) fn census() -> Result<Census> {
    let mut uids: Vec<String> = endpoints()?.into_iter().map(|e| e.uid).collect();
    uids.extend(
        registry::streaming()
            .into_iter()
            .filter_map(registry::uid_of),
    );
    uids.sort_unstable();
    uids.dedup();
    let host = host();
    let name = |d: Option<cpal::Device>| d.and_then(|d| d.name().ok());
    Ok((
        uids,
        name(host.default_input_device()),
        name(host.default_output_device()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uids_number_devices_that_share_a_name() {
        assert_eq!(uid("USB Audio", 0), "USB Audio");
        assert_eq!(uid("USB Audio", 1), "USB Audio #2");
    }

    #[test]
    fn buffer_ranges_stay_inside_what_is_offered() {
        // Runs with or without audio devices: whatever is listed is sane.
        for d in devices().unwrap_or_default() {
            assert!(d.buffer_frames.min >= BUFFER_FRAMES.min, "{d:?}");
            assert!(d.buffer_frames.max <= BUFFER_FRAMES.max, "{d:?}");
            assert!(d.input_channels + d.output_channels > 0, "{d:?}");
            assert_eq!(registry::uid_of(d.id).as_deref(), Some(d.uid.as_str()));
        }
    }
}
