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

/// Host-time ticks (a delivered message's time) to nanoseconds: a tick
/// is a nanosecond here.
pub fn host_to_nanos(ticks: u64) -> u64 {
    ticks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_wall_clock() {
        use std::time::Duration;
        // Each host reading sits between two wall readings, so the span it
        // measures is bounded by them however the thread is scheduled.
        let (before0, t0, after0) = (Instant::now(), host_now(), Instant::now());
        std::thread::sleep(Duration::from_millis(20));
        let (before1, t1, after1) = (Instant::now(), host_now(), Instant::now());
        let host = Duration::from_nanos(host_to_nanos(t1 - t0));
        let (least, most) = (before1 - after0, after1 - before0);
        assert!(
            least <= host && host <= most,
            "host {host:?} outside {least:?}..{most:?}"
        );
    }
}
