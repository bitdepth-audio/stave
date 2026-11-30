//! Reading a device's latency components for one direction.
//!
//! Queried on the device the IOProc runs on: a duplex aggregate reports
//! its own input latency (it adds the drift-compensation resampler; on a
//! MacBook Air the built-in mic reads 0 frames direct, 33 through the
//! aggregate), which is what the callback actually experiences.

use super::devices::{scope, streams};
use super::ffi::hal::*;
use super::property::{address, get, get_bytes, global};
use crate::buffer_list::channels_per_buffer;
use crate::device_info::DeviceId;
use crate::error::Result;
use crate::latency::DirectionLatency;

/// Index of the stream holding global channel `channel`, given each
/// stream's channel count.
pub(crate) fn stream_index(per_stream: &[u32], channel: u32) -> Option<usize> {
    let mut first = 0;
    per_stream.iter().position(|&n| {
        let hit = channel < first + n;
        first += n;
        hit
    })
}

/// Latency of `device` in one direction, taking the stream latency from
/// the stream that carries `first_channel` (our window on an aggregate).
pub(crate) fn direction_latency(
    device: DeviceId,
    input: bool,
    first_channel: u32,
    buffer: u32,
) -> Result<DirectionLatency> {
    let s = scope(input);
    let layout = get_bytes(
        device.0,
        address(kAudioDevicePropertyStreamConfiguration, s),
        "kAudioDevicePropertyStreamConfiguration",
    )?;
    let ids = streams(device, input)?;
    let index = channels_per_buffer(&layout).and_then(|c| stream_index(&c, first_channel));
    let stream = match index.and_then(|i| ids.get(i)) {
        Some(&id) => get(
            id,
            global(kAudioStreamPropertyLatency),
            "kAudioStreamPropertyLatency",
        )?,
        None => 0,
    };
    Ok(DirectionLatency {
        device: get(
            device.0,
            address(kAudioDevicePropertyLatency, s),
            "kAudioDevicePropertyLatency",
        )?,
        safety_offset: get(
            device.0,
            address(kAudioDevicePropertySafetyOffset, s),
            "kAudioDevicePropertySafetyOffset",
        )?,
        buffer,
        stream,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_stream_for_channel() {
        let per = [2, 0, 1, 8];
        assert_eq!(stream_index(&per, 0), Some(0));
        assert_eq!(stream_index(&per, 1), Some(0));
        assert_eq!(stream_index(&per, 2), Some(2));
        assert_eq!(stream_index(&per, 10), Some(3));
        assert_eq!(stream_index(&per, 11), None);
    }
}
