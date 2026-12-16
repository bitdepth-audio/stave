//! What opening and listing a host device decide, as pure functions of
//! what the host reported: the stream to ask for, the rates and buffer
//! sizes to offer, device uids, which device is the default, and a
//! direction's latency.

use crate::device_info::{BufferRange, DeviceId, DeviceInfo};
use crate::error::{Error, Result};
use crate::latency::DirectionLatency;

/// Buffer sizes offered where the host gives no narrower range (WASAPI
/// shared mode accepts any request and runs at its own period anyway).
pub(crate) const BUFFER_FRAMES: BufferRange = BufferRange { min: 16, max: 8192 };

/// The sample formats the callbacks convert, best first.
const FORMATS: [cpal::SampleFormat; 3] = [
    cpal::SampleFormat::F32,
    cpal::SampleFormat::I32,
    cpal::SampleFormat::I16,
];

/// One direction's stream as it will be asked for.
#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) config: cpal::StreamConfig,
    pub(crate) format: cpal::SampleFormat,
}

/// How one direction of `device` runs at `rate` (its own, `default`'s,
/// if `None`) with blocks of `frames`: at `default`'s channel count, in
/// the best format the host lists (`ranges`) for that count and rate.
pub(crate) fn request(
    device: DeviceId,
    input: bool,
    default: &cpal::SupportedStreamConfig,
    ranges: &[cpal::SupportedStreamConfigRange],
    rate: Option<f64>,
    frames: u32,
) -> Result<Request> {
    let channels = default.channels();
    let wanted = rate.map_or(default.sample_rate().0, |r| r.round() as u32);
    let at_rate: Vec<cpal::SampleFormat> = ranges
        .iter()
        .filter(|r| r.channels() == channels)
        .filter(|r| (r.min_sample_rate().0..=r.max_sample_rate().0).contains(&wanted))
        .map(|r| r.sample_format())
        .collect();
    if at_rate.is_empty() {
        return Err(Error::SampleRateUnsupported {
            device,
            requested: f64::from(wanted),
            available: rates(ranges, channels),
        });
    }
    let format = FORMATS
        .into_iter()
        .find(|f| at_rate.contains(f))
        .ok_or_else(|| Error::UnsupportedFormat {
            device,
            input,
            found: format!("{at_rate:?}"),
        })?;
    Ok(Request {
        config: cpal::StreamConfig {
            channels,
            sample_rate: cpal::SampleRate(wanted),
            buffer_size: cpal::BufferSize::Fixed(frames),
        },
        format,
    })
}

/// The rates `ranges` hold at `channels`, as sorted ranges.
pub(crate) fn rates(ranges: &[cpal::SupportedStreamConfigRange], channels: u16) -> Vec<(f64, f64)> {
    let mut rates: Vec<(u32, u32)> = ranges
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

/// The buffer sizes to offer for `config`: the host's range inside
/// [`BUFFER_FRAMES`], or all of it where the host gives none (or one
/// that lies wholly outside).
pub(crate) fn buffer_range(config: &cpal::SupportedStreamConfig) -> BufferRange {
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

/// The uid of each device of a listing, given its name and whether it is
/// one of the host's defaults appended after the listed devices. A uid
/// is the name, which is all the hosts give that survives a restart,
/// numbered from the second device of that name. An appended default
/// whose name is already listed is that device again: `None`.
pub(crate) fn uids(names: &[(&str, bool)]) -> Vec<Option<String>> {
    let mut kept: Vec<&str> = Vec::new();
    names
        .iter()
        .map(|&(name, appended_default)| {
            let nth = kept.iter().filter(|k| **k == name).count();
            if appended_default && nth > 0 {
                return None;
            }
            kept.push(name);
            Some(match nth {
                0 => name.to_owned(),
                n => format!("{name} #{}", n + 1),
            })
        })
        .collect()
}

/// The device of `list` the host calls its default for a direction,
/// given that default's `name`: the first of that name with channels in
/// the direction.
pub(crate) fn default_of(list: &[DeviceInfo], name: Option<&str>, input: bool) -> Option<DeviceId> {
    let name = name?;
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

/// One direction's latency from what its stream measured: the device's
/// `block`, the `delay` the host reported between a block's callback and
/// its samples at the converter (which includes the block), and the
/// bridge's `cushion` (input only). All in frames.
pub(crate) fn direction_latency(block: u32, delay: u32, cushion: u32) -> DirectionLatency {
    DirectionLatency {
        device: delay.saturating_sub(block),
        safety_offset: cushion,
        buffer: block,
        stream: 0,
    }
}

/// The uids of a census: the `listed` devices and the ones this process
/// is `streaming` on, which a host may leave out of its list meanwhile
/// (so opening a stream is not a device-list change). Sorted, each once.
pub(crate) fn census_uids(mut listed: Vec<String>, streaming: Vec<String>) -> Vec<String> {
    listed.extend(streaming);
    listed.sort_unstable();
    listed.dedup();
    listed
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::SampleFormat::{F32, I16, I32, U8};

    const DEVICE: DeviceId = DeviceId(7);
    const ANY: cpal::SupportedBufferSize = cpal::SupportedBufferSize::Unknown;

    fn range(
        channels: u16,
        lo: u32,
        hi: u32,
        format: cpal::SampleFormat,
    ) -> cpal::SupportedStreamConfigRange {
        cpal::SupportedStreamConfigRange::new(
            channels,
            cpal::SampleRate(lo),
            cpal::SampleRate(hi),
            ANY,
            format,
        )
    }

    fn default(channels: u16, rate: u32) -> cpal::SupportedStreamConfig {
        cpal::SupportedStreamConfig::new(channels, cpal::SampleRate(rate), ANY, I16)
    }

    #[test]
    fn a_request_is_the_best_format_listed_for_the_channels_and_rate() {
        // Float exists only at 8 channels and at another rate; at stereo
        // 48 kHz the host lists i16 before i32.
        let ranges = [
            range(8, 48_000, 48_000, F32),
            range(2, 44_100, 44_100, F32),
            range(2, 48_000, 48_000, I16),
            range(2, 44_100, 96_000, I32),
        ];
        let r = request(DEVICE, false, &default(2, 48_000), &ranges, None, 256).unwrap();
        assert_eq!(r.format, I32);
        assert_eq!(r.config.channels, 2);
        assert_eq!(r.config.sample_rate, cpal::SampleRate(48_000));
        assert_eq!(r.config.buffer_size, cpal::BufferSize::Fixed(256));
        // An asked rate replaces the device's own.
        let r = request(
            DEVICE,
            false,
            &default(2, 48_000),
            &ranges,
            Some(44_100.2),
            64,
        )
        .unwrap();
        assert_eq!((r.format, r.config.sample_rate.0), (F32, 44_100));
    }

    #[test]
    fn a_rate_the_channel_count_lacks_is_refused_with_what_it_has() {
        let ranges = [
            range(2, 48_000, 48_000, F32),
            range(2, 44_100, 44_100, F32),
            range(1, 16_000, 16_000, I16),
        ];
        let error = request(
            DEVICE,
            true,
            &default(1, 16_000),
            &ranges,
            Some(48_000.0),
            64,
        );
        assert_eq!(
            error.unwrap_err(),
            Error::SampleRateUnsupported {
                device: DEVICE,
                requested: 48_000.0,
                available: vec![(16_000.0, 16_000.0)],
            }
        );
    }

    #[test]
    fn a_device_with_only_formats_nothing_converts_is_refused() {
        let ranges = [range(2, 48_000, 48_000, U8)];
        let error = request(DEVICE, true, &default(2, 48_000), &ranges, None, 64);
        assert_eq!(
            error.unwrap_err(),
            Error::UnsupportedFormat {
                device: DEVICE,
                input: true,
                found: "[U8]".into(),
            }
        );
    }

    #[test]
    fn rates_are_sorted_once_each_for_the_channel_count() {
        let ranges = [
            range(2, 48_000, 48_000, F32),
            range(2, 44_100, 96_000, I16),
            range(2, 48_000, 48_000, I16),
            range(6, 8_000, 8_000, I16),
        ];
        assert_eq!(
            rates(&ranges, 2),
            [(44_100.0, 96_000.0), (48_000.0, 48_000.0)]
        );
    }

    #[test]
    fn buffer_ranges_stay_inside_what_is_offered() {
        let offered = |min, max| {
            let size = cpal::SupportedBufferSize::Range { min, max };
            buffer_range(&cpal::SupportedStreamConfig::new(
                2,
                cpal::SampleRate(48_000),
                size,
                F32,
            ))
        };
        assert_eq!(offered(64, 2048), BufferRange { min: 64, max: 2048 });
        assert_eq!(offered(1, 1 << 20), BUFFER_FRAMES);
        assert_eq!(offered(4, 512), BufferRange { min: 16, max: 512 });
        // A range wholly outside: everything is offered and the host rounds.
        assert_eq!(offered(1, 8), BUFFER_FRAMES);
        assert_eq!(offered(16_384, 65_536), BUFFER_FRAMES);
        assert_eq!(buffer_range(&default(2, 48_000)), BUFFER_FRAMES);
    }

    #[test]
    fn uids_number_devices_that_share_a_name() {
        let listed = [
            ("USB Audio", false),
            ("Speakers", false),
            ("USB Audio", false),
        ];
        let expected = ["USB Audio", "Speakers", "USB Audio #2"].map(|u| Some(u.to_owned()));
        assert_eq!(uids(&listed), expected);
    }

    #[test]
    fn an_appended_default_is_a_device_only_if_the_list_lacks_its_name() {
        // ALSA's `default` when it is not a listed name, and when it is.
        let unlisted = [("hw:0", false), ("default", true), ("default", true)];
        assert_eq!(
            uids(&unlisted),
            [Some("hw:0".to_owned()), Some("default".to_owned()), None]
        );
        let listed = [("default", false), ("default", true)];
        assert_eq!(uids(&listed), [Some("default".to_owned()), None]);
    }

    fn device(id: u32, name: &str, inputs: u32, outputs: u32) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId(id),
            uid: name.to_owned(),
            name: name.to_owned(),
            input_channels: inputs,
            output_channels: outputs,
            input_names: Vec::new(),
            output_names: Vec::new(),
            nominal_sample_rate: 48_000.0,
            sample_rates: Vec::new(),
            buffer_frames: BUFFER_FRAMES,
            is_default_input: false,
            is_default_output: false,
        }
    }

    #[test]
    fn the_default_is_the_named_device_that_serves_the_direction() {
        // Two WASAPI endpoints of one name, an output and an input.
        let list = [
            device(1, "Other", 2, 2),
            device(2, "USB Audio", 0, 2),
            device(3, "USB Audio", 1, 0),
        ];
        assert_eq!(
            default_of(&list, Some("USB Audio"), false),
            Some(DeviceId(2))
        );
        assert_eq!(
            default_of(&list, Some("USB Audio"), true),
            Some(DeviceId(3))
        );
        assert_eq!(default_of(&list, Some("Gone"), true), None);
        assert_eq!(default_of(&list, None, false), None);
    }

    #[test]
    fn latency_is_the_block_plus_what_the_host_adds_to_it() {
        let l = direction_latency(480, 1_056, 0);
        assert_eq!(
            (l.buffer, l.device, l.safety_offset, l.stream),
            (480, 576, 0, 0)
        );
        assert_eq!(l.total_frames(), 1_056);
        // A host that reports less than the block adds nothing.
        let l = direction_latency(480, 100, 480);
        assert_eq!((l.buffer, l.device, l.safety_offset), (480, 0, 480));
    }

    #[test]
    fn a_census_keeps_a_streaming_device_the_host_stopped_listing() {
        let listed = vec!["b".to_owned(), "a".to_owned()];
        let with_stream = census_uids(listed.clone(), vec!["hw:0".to_owned(), "a".to_owned()]);
        assert_eq!(with_stream, ["a", "b", "hw:0"]);
        // The same census as when the host listed it itself.
        let mut before = listed;
        before.push("hw:0".to_owned());
        assert_eq!(census_uids(before, Vec::new()), with_stream);
    }
}
