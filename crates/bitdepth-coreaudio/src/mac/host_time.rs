//! `mach_absolute_time`, the clock HAL timestamps are in.

use super::ffi::system::{mach_absolute_time, mach_timebase_info, mach_timebase_info_data_t};
use std::sync::OnceLock;

/// `(numer, denom)`: nanoseconds = ticks * numer / denom.
pub fn timebase() -> (u32, u32) {
    static TB: OnceLock<(u32, u32)> = OnceLock::new();
    *TB.get_or_init(|| {
        let mut info = mach_timebase_info_data_t::default();
        // SAFETY: `info` is a valid out-pointer.
        unsafe { mach_timebase_info(&mut info) };
        if info.denom == 0 {
            (1, 1)
        } else {
            (info.numer, info.denom)
        }
    })
}

/// Current host time in ticks. Realtime-safe (a commpage read).
pub fn host_time_now() -> u64 {
    // SAFETY: no preconditions.
    unsafe { mach_absolute_time() }
}

/// Host-time ticks to nanoseconds.
pub fn host_time_to_nanos(ticks: u64) -> u64 {
    let (numer, denom) = timebase();
    (ticks as u128 * numer as u128 / denom as u128) as u64
}
