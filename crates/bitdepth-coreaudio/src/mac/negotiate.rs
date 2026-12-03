//! Setting a device's nominal rate and IO buffer size, and confirming
//! the device actually took them.

use super::devices::{buffer_range, nominal_rate, sample_rates};
use super::ffi::hal::*;
use super::property::{get, global, set};
use crate::device_info::{rate_supported, same_rate, DeviceId};
use crate::error::{Error, Result};
use std::time::{Duration, Instant};

/// Rate changes are asynchronous; real devices settle in well under this.
const RATE_SETTLE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(5);

/// A nominal rate this process changed. Dropping it puts the device back
/// at its original rate, unless something else changed the rate since
/// (then the newer choice stands).
pub(crate) struct RateGuard {
    device: DeviceId,
    original: f64,
    set: f64,
}

impl Drop for RateGuard {
    fn drop(&mut self) {
        if nominal_rate(self.device).is_ok_and(|now| same_rate(now, self.set)) {
            // Best effort: the device may be gone.
            let _ = set(
                self.device.0,
                global(kAudioDevicePropertyNominalSampleRate),
                &self.original,
                "restore kAudioDevicePropertyNominalSampleRate",
            );
        }
    }
}

/// Puts `device` at `rate`, waiting for the change to land. Returns a
/// guard that restores the old rate if this call changed it.
pub(crate) fn ensure_rate(device: DeviceId, rate: f64) -> Result<Option<RateGuard>> {
    let original = nominal_rate(device)?;
    if same_rate(original, rate) {
        return Ok(None);
    }
    let available = sample_rates(device)?;
    if !rate_supported(&available, rate) {
        return Err(Error::SampleRateUnsupported {
            device,
            requested: rate,
            available,
        });
    }
    set(
        device.0,
        global(kAudioDevicePropertyNominalSampleRate),
        &rate,
        "set kAudioDevicePropertyNominalSampleRate",
    )?;
    let guard = RateGuard {
        device,
        original,
        set: rate,
    };
    let deadline = Instant::now() + RATE_SETTLE;
    loop {
        let actual = nominal_rate(device)?;
        if same_rate(actual, rate) {
            return Ok(Some(guard));
        }
        if Instant::now() > deadline {
            return Err(Error::SampleRateNotApplied {
                device,
                requested: rate,
                actual,
            });
        }
        std::thread::sleep(POLL);
    }
}

/// Sets this process's IO buffer on `device` and confirms it read back.
pub(crate) fn ensure_buffer(device: DeviceId, frames: u32) -> Result<()> {
    let range = buffer_range(device)?;
    if !range.contains(frames) {
        return Err(Error::BufferSizeOutOfRange {
            device,
            requested: frames,
            min: range.min,
            max: range.max,
        });
    }
    let addr = global(kAudioDevicePropertyBufferFrameSize);
    set(
        device.0,
        addr,
        &frames,
        "set kAudioDevicePropertyBufferFrameSize",
    )?;
    let actual: u32 = get(device.0, addr, "kAudioDevicePropertyBufferFrameSize")?;
    if actual != frames {
        return Err(Error::BufferSizeNotApplied {
            device,
            requested: frames,
            actual,
        });
    }
    Ok(())
}
