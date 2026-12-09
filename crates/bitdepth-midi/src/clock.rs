//! The host clock off macOS: nanoseconds on the monotonic clock
//! (`QueryPerformanceCounter`, `CLOCK_MONOTONIC`), counted from the first
//! call in the process.

use std::sync::OnceLock;
use std::time::Instant;

/// Current host time in ticks. Realtime-safe once it has been called.
pub fn host_now() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Host-time ticks (a [`crate::Message::time`]) to nanoseconds: a tick
/// is a nanosecond here.
pub fn host_to_nanos(ticks: u64) -> u64 {
    ticks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_wall_clock() {
        let (t0, w0) = (host_now(), Instant::now());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let host = host_to_nanos(host_now() - t0) as f64;
        let wall = w0.elapsed().as_nanos() as f64;
        assert!((host / wall - 1.0).abs() < 0.05, "host {host} wall {wall}");
    }
}
