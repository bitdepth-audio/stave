//! Device enumeration and per-device queries.

use super::ffi::hal::*;
use super::property::{address, get, get_bytes, get_string, get_vec, global};
use crate::buffer_list;
use crate::device_info::{BufferRange, DeviceId, DeviceInfo};
use crate::error::{Error, Result};

pub(crate) fn scope(input: bool) -> u32 {
    if input {
        kAudioObjectPropertyScopeInput
    } else {
        kAudioObjectPropertyScopeOutput
    }
}

/// Every device the HAL knows, with defaults flagged.
pub fn devices() -> Result<Vec<DeviceInfo>> {
    let ids: Vec<u32> = get_vec(
        kAudioObjectSystemObject,
        global(kAudioHardwarePropertyDevices),
        "kAudioHardwarePropertyDevices",
    )?;
    let din = default_device(true).ok();
    let dout = default_device(false).ok();
    ids.into_iter()
        .map(|id| {
            let mut info = device_info(DeviceId(id))?;
            info.is_default_input = Some(info.id) == din;
            info.is_default_output = Some(info.id) == dout;
            Ok(info)
        })
        .collect()
}

/// The system default device for a direction.
pub fn default_device(input: bool) -> Result<DeviceId> {
    let (sel, call) = if input {
        (
            kAudioHardwarePropertyDefaultInputDevice,
            "kAudioHardwarePropertyDefaultInputDevice",
        )
    } else {
        (
            kAudioHardwarePropertyDefaultOutputDevice,
            "kAudioHardwarePropertyDefaultOutputDevice",
        )
    };
    match get::<u32>(kAudioObjectSystemObject, global(sel), call)? {
        0 => Err(Error::NoDefaultDevice { input }),
        id => Ok(DeviceId(id)),
    }
}

/// One device's description (defaults not flagged; see [`devices`]).
pub(crate) fn device_info(id: DeviceId) -> Result<DeviceInfo> {
    let uid = get_string(
        id.0,
        global(kAudioDevicePropertyDeviceUID),
        "kAudioDevicePropertyDeviceUID",
    )
    .map_err(|e| not_found(id, e))?;
    Ok(DeviceInfo {
        id,
        uid,
        name: get_string(
            id.0,
            global(kAudioObjectPropertyName),
            "kAudioObjectPropertyName",
        )?,
        input_channels: channels(id, true)?,
        output_channels: channels(id, false)?,
        input_names: channel_names(id, true),
        output_names: channel_names(id, false),
        nominal_sample_rate: nominal_rate(id)?,
        sample_rates: sample_rates(id)?,
        buffer_frames: buffer_range(id)?,
        is_default_input: false,
        is_default_output: false,
    })
}

/// The driver's name for each channel (1-based elements), empty if none.
pub(crate) fn channel_names(id: DeviceId, input: bool) -> Vec<String> {
    let n = channels(id, input).unwrap_or(0);
    (1..=n)
        .map(|ch| {
            let addr = AudioObjectPropertyAddress {
                mSelector: kAudioObjectPropertyElementName,
                mScope: scope(input),
                mElement: ch,
            };
            get_string(id.0, addr, "kAudioObjectPropertyElementName").unwrap_or_default()
        })
        .collect()
}

/// `kAudioHardwareBadObjectError` ('!obj') reads as "not found".
fn not_found(id: DeviceId, e: Error) -> Error {
    match e {
        Error::Os { status, .. } if status == crate::fourcc::fourcc(b"!obj") as i32 => {
            Error::DeviceNotFound(id)
        }
        e => e,
    }
}

pub(crate) fn channels(id: DeviceId, input: bool) -> Result<u32> {
    let call = "kAudioDevicePropertyStreamConfiguration";
    let bytes = get_bytes(
        id.0,
        address(kAudioDevicePropertyStreamConfiguration, scope(input)),
        call,
    )?;
    buffer_list::total_channels(&bytes).ok_or(Error::BadPropertySize {
        call,
        expected: 8,
        got: bytes.len(),
    })
}

pub(crate) fn nominal_rate(id: DeviceId) -> Result<f64> {
    get(
        id.0,
        global(kAudioDevicePropertyNominalSampleRate),
        "kAudioDevicePropertyNominalSampleRate",
    )
}

pub(crate) fn sample_rates(id: DeviceId) -> Result<Vec<(f64, f64)>> {
    let r: Vec<AudioValueRange> = get_vec(
        id.0,
        global(kAudioDevicePropertyAvailableNominalSampleRates),
        "kAudioDevicePropertyAvailableNominalSampleRates",
    )?;
    Ok(r.iter().map(|r| (r.mMinimum, r.mMaximum)).collect())
}

pub(crate) fn buffer_range(id: DeviceId) -> Result<BufferRange> {
    let r: AudioValueRange = get(
        id.0,
        global(kAudioDevicePropertyBufferFrameSizeRange),
        "kAudioDevicePropertyBufferFrameSizeRange",
    )?;
    Ok(BufferRange {
        min: r.mMinimum.ceil() as u32,
        max: r.mMaximum.floor() as u32,
    })
}

/// Stream object ids for one direction.
pub(crate) fn streams(id: DeviceId, input: bool) -> Result<Vec<u32>> {
    get_vec(
        id.0,
        address(kAudioDevicePropertyStreams, scope(input)),
        "kAudioDevicePropertyStreams",
    )
}

/// Whether `id` names a device that exists and is alive (false once it
/// is unplugged or destroyed).
pub fn device_alive(id: DeviceId) -> bool {
    get::<u32>(
        id.0,
        global(kAudioDevicePropertyDeviceIsAlive),
        "kAudioDevicePropertyDeviceIsAlive",
    )
    .is_ok_and(|alive| alive != 0)
}
