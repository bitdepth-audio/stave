//! What the process has cost so far, from the OS: CPU time everywhere;
//! involuntary context switches on Unix; instructions and cycles on macOS.

use std::time::Duration;

/// Totals over every thread of the process.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    /// User plus system time.
    pub cpu: Duration,
    /// Times a thread was taken off its core (macOS does not count the
    /// times one gave it up).
    pub preempted: Option<u64>,
    /// Instructions retired and cycles spent.
    pub work: Option<(u64, u64)>,
}

impl Counters {
    /// What was spent since `earlier`.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            cpu: self.cpu - earlier.cpu,
            preempted: self.preempted.zip(earlier.preempted).map(|(a, b)| a - b),
            work: self
                .work
                .zip(earlier.work)
                .map(|(a, b)| (a.0 - b.0, a.1 - b.1)),
        }
    }

    /// The totals now.
    pub fn now() -> Self {
        os::now()
    }
}

#[cfg(unix)]
mod os {
    use std::time::Duration;

    use super::Counters;

    pub fn now() -> Counters {
        // SAFETY: getrusage writes into the zeroed struct we own.
        let ru = unsafe {
            let mut ru: libc::rusage = std::mem::zeroed();
            libc::getrusage(libc::RUSAGE_SELF, &mut ru);
            ru
        };
        let tv = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
        Counters {
            cpu: tv(ru.ru_utime) + tv(ru.ru_stime),
            preempted: Some(ru.ru_nivcsw as u64),
            work: work(),
        }
    }

    /// The process's instruction and cycle counters (Apple Silicon keeps
    /// them for every process, no privilege needed).
    #[cfg(target_os = "macos")]
    fn work() -> Option<(u64, u64)> {
        // SAFETY: proc_pid_rusage fills the zeroed rusage_info_v4 we own
        // for our own pid, or fails and leaves it.
        let (status, info) = unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let status =
                libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut info).cast());
            (status, info)
        };
        (status == 0 && info.ri_instructions > 0).then_some((info.ri_instructions, info.ri_cycles))
    }

    #[cfg(not(target_os = "macos"))]
    fn work() -> Option<(u64, u64)> {
        None
    }
}

#[cfg(windows)]
mod os {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    use super::Counters;

    pub fn now() -> Counters {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let [mut created, mut exited, mut kernel, mut user] = [zero; 4];
        // SAFETY: the current-process pseudo handle needs no closing; each
        // pointer is to a FILETIME we own.
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            );
        }
        // FILETIMEs count 100 ns ticks.
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        Counters {
            cpu: Duration::from_nanos((ticks(kernel) + ticks(user)) * 100),
            preempted: None,
            work: None,
        }
    }
}
