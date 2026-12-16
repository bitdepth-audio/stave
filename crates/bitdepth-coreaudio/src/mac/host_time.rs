//! Host time on macOS: `mach_absolute_time`, the clock HAL (and
//! CoreMIDI) timestamps are in, as nanoseconds.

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

/// Now on the host clock, in nanoseconds: what a
/// [`Timestamp::host_time`](crate::Timestamp::host_time) is compared
/// with. Realtime-safe (a commpage read) once it has been called (the
/// stream's open calls it).
pub fn host_time_now() -> u64 {
    // SAFETY: no preconditions.
    host_time_to_nanos(unsafe { mach_absolute_time() })
}

/// A reading of the system's own monotonic counter
/// (`mach_absolute_time` ticks, as the HAL and CoreMIDI stamp events)
/// as host-clock nanoseconds.
pub fn host_time_to_nanos(ticks: u64) -> u64 {
    let (numer, denom) = timebase();
    (ticks as u128 * numer as u128 / denom as u128) as u64
}
