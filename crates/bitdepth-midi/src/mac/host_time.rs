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

/// Host-time ticks (a [`crate::Message::time`]) to nanoseconds.
pub fn host_to_nanos(ticks: u64) -> u64 {
    let (numer, denom) = timebase();
    (ticks as u128 * numer as u128 / denom as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_wall_clock() {
        let (t0, w0) = (host_now(), std::time::Instant::now());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let host = host_to_nanos(host_now() - t0) as f64;
        let wall = w0.elapsed().as_nanos() as f64;
        assert!((host / wall - 1.0).abs() < 0.05, "host {host} wall {wall}");
    }
}
