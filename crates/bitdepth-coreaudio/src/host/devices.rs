//! Device enumeration and per-device queries.

use super::negotiate;
use super::registry;
use crate::device_info::{DeviceId, DeviceInfo};
use crate::error::{Error, Result};
use cpal::traits::{DeviceTrait, HostTrait};
use std::sync::{Mutex, MutexGuard, PoisonError};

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

/// cpal's host for this platform.
fn host() -> cpal::Host {
    #[cfg(windows)]
    super::com::keep();
    cpal::default_host()
}

/// Held by the one thread that is listing devices or opening streams on
/// listed ones.
static LISTING: Mutex<()> = Mutex::new(());

fn exclusive() -> MutexGuard<'static, ()> {
    LISTING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The host's devices, to this thread alone until it drops them. ALSA
/// lists by opening every device in both directions, leaves out any it
/// cannot open, and keeps the ones it lists open: two listings at once
/// (the watcher's and an open's) can each hide an exclusive hardware
/// device from the other, and so can a listing beside a stream that is
/// still being built. So there is one at a time, process-wide, and an
/// open keeps its listing until its streams are registered.
pub(crate) struct Listing {
    // Dropped (closing the devices) before the lock is released.
    endpoints: Vec<Endpoint>,
    _exclusive: MutexGuard<'static, ()>,
}

impl Listing {
    pub(crate) fn endpoints(&self) -> &[Endpoint] {
        &self.endpoints
    }

    /// The listing with only the devices of `ids` still open (an ALSA
    /// device left open here could be the hardware behind one of them).
    pub(crate) fn only(mut self, ids: &[DeviceId]) -> Self {
        self.endpoints.retain(|e| ids.contains(&e.id));
        self
    }

    /// The listed device with this id.
    pub(crate) fn find(&self, id: DeviceId) -> Result<&Endpoint> {
        self.endpoints
            .iter()
            .find(|e| e.id == id)
            .ok_or(Error::DeviceNotFound(id))
    }
}

/// Every device the host lists, then the defaults if the list lacks them
/// (ALSA's `default` is not always a listed name).
pub(crate) fn listing() -> Result<Listing> {
    let exclusive = exclusive();
    let host = host();
    let listed = host.devices().map_err(|e| failed("devices", e))?;
    let defaults = [host.default_output_device(), host.default_input_device()];
    let named: Vec<(cpal::Device, String, bool)> = listed
        .map(|d| (d, false))
        .chain(defaults.into_iter().flatten().map(|d| (d, true)))
        .filter_map(|(device, appended)| Some((device.name().ok()?, device, appended)))
        .map(|(name, device, appended)| (device, name, appended))
        .collect();
    let names: Vec<(&str, bool)> = named.iter().map(|(_, n, a)| (n.as_str(), *a)).collect();
    let uids = negotiate::uids(&names);
    let found = named
        .into_iter()
        .zip(uids)
        .filter_map(|((device, name, _), uid)| {
            let uid = uid?;
            Some(Endpoint {
                id: registry::id_of(&uid),
                uid,
                name,
                device,
            })
        });
    Ok(Listing {
        endpoints: found.collect(),
        _exclusive: exclusive,
    })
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
        sample_rates: negotiate::rates(&ranges(&e.device, output.is_none()), clock.channels()),
        buffer_frames: negotiate::buffer_range(clock),
        is_default_input: false,
        is_default_output: false,
    };
    registry::remember(&info);
    Some(info)
}

/// The listed device the host calls its default for a direction.
fn default_of(list: &[DeviceInfo], input: bool) -> Option<DeviceId> {
    let host = host();
    let default = if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    };
    let name = default.and_then(|d| d.name().ok());
    negotiate::default_of(list, name.as_deref(), input)
}

/// Every device that can be described, with defaults flagged: the listed
/// ones, and any this process has a stream on that the host leaves out
/// of its list meanwhile.
pub fn devices() -> Result<Vec<DeviceInfo>> {
    let listing = listing()?;
    let mut list: Vec<DeviceInfo> = listing.endpoints().iter().filter_map(describe).collect();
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
    registry::streaming().contains(&id) || listing().is_ok_and(|l| l.find(id).is_ok())
}

/// The names of what is there now, for noticing changes: every device's
/// uid (sorted) and the default input's and output's names.
pub(crate) type Census = (Vec<String>, Option<String>, Option<String>);

pub(crate) fn census() -> Result<Census> {
    let listing = listing()?;
    let listed: Vec<String> = listing.endpoints().iter().map(|e| e.uid.clone()).collect();
    let streaming = registry::streaming()
        .into_iter()
        .filter_map(registry::uid_of)
        .collect();
    let uids = negotiate::census_uids(listed, streaming);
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// With or without audio devices: a census (the watcher's look) does
    /// not start while another thread holds a listing.
    #[test]
    fn a_listing_waits_for_the_one_before_it() {
        let held = exclusive();
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let looking = std::thread::spawn(move || {
            let _ = census();
            flag.store(true, Ordering::Release);
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !done.load(Ordering::Acquire),
            "listed beside a held listing"
        );
        drop(held);
        looking.join().unwrap();
        assert!(done.load(Ordering::Acquire));
    }

    /// Runs with or without audio devices: whatever is listed can serve
    /// a direction and is known to the registry by its uid. (The rules
    /// that produce a listing are tested in `negotiate`.)
    #[test]
    fn listed_devices_serve_a_direction_and_are_registered() {
        for d in devices().unwrap_or_default() {
            assert!(d.input_channels + d.output_channels > 0, "{d:?}");
            assert_eq!(registry::uid_of(d.id).as_deref(), Some(d.uid.as_str()));
        }
    }
}
