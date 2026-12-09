//! Host time on Windows and Linux: the system's monotonic clock, the
//! one `QueryPerformanceCounter` and `CLOCK_MONOTONIC` read.

/// Windows: the performance counter, in counts of its own frequency.
#[cfg(windows)]
mod os {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };

    pub(super) fn ticks() -> u64 {
        let mut count = 0;
        // SAFETY: `count` is a live i64 to write to.
        unsafe { QueryPerformanceCounter(&mut count) };
        count as u64
    }

    pub(super) fn ticks_per_second() -> u64 {
        static FREQUENCY: OnceLock<u64> = OnceLock::new();
        *FREQUENCY.get_or_init(|| {
            let mut frequency = 0;
            // SAFETY: `frequency` is a live i64 to write to.
            unsafe { QueryPerformanceFrequency(&mut frequency) };
            (frequency as u64).max(1)
        })
    }
}

/// Linux: `CLOCK_MONOTONIC`, in nanoseconds.
#[cfg(target_os = "linux")]
mod os {
    pub(super) fn ticks() -> u64 {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `now` is a live timespec to write to.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
    }

    pub(super) fn ticks_per_second() -> u64 {
        1_000_000_000
    }
}

/// Now on the host clock, in nanoseconds: what a
/// [`Timestamp::host_time`](crate::Timestamp::host_time) is compared
/// with. Realtime-safe once it has been called (the stream's open calls
/// it).
pub fn host_time_now() -> u64 {
    host_time_to_nanos(os::ticks())
}

/// A reading of the system's own monotonic counter (Windows:
/// `QueryPerformanceCounter` counts; Linux: `CLOCK_MONOTONIC`
/// nanoseconds) as host-clock nanoseconds.
pub fn host_time_to_nanos(ticks: u64) -> u64 {
    (u128::from(ticks) * 1_000_000_000 / u128::from(os::ticks_per_second())) as u64
}
