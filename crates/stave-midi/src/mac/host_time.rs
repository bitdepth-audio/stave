//! `mach_absolute_time`, the clock CoreMIDI timestamps are in.

use std::sync::OnceLock;

use super::ffi::mach::{mach_absolute_time, mach_timebase_info, mach_timebase_info_data_t};

/// `(numer, denom)`: nanoseconds = ticks * numer / denom.
fn timebase() -> (u32, u32) {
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
pub fn host_now() -> u64 {
    // SAFETY: no preconditions.
    unsafe { mach_absolute_time() }
}

/// Host-time ticks (a delivered message's time) to nanoseconds.
pub fn host_to_nanos(ticks: u64) -> u64 {
    let (numer, denom) = timebase();
    (ticks as u128 * numer as u128 / denom as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_wall_clock() {
        use std::time::{Duration, Instant};
        // Each host reading sits between two wall readings, so the span it
        // measures is bounded by them however the thread is scheduled.
        let (before0, t0, after0) = (Instant::now(), host_now(), Instant::now());
        std::thread::sleep(Duration::from_millis(20));
        let (before1, t1, after1) = (Instant::now(), host_now(), Instant::now());
        let host = Duration::from_nanos(host_to_nanos(t1 - t0));
        let slack = Duration::from_micros(200); // tick-to-nanosecond rounding
        let (least, most) = (before1 - after0, after1 - before0);
        assert!(
            least <= host + slack && host <= most + slack,
            "host {host:?} outside {least:?}..{most:?}"
        );
    }
}
