//! Linux: the calling thread asks for `SCHED_FIFO`, which runs it ahead
//! of every normally scheduled thread. The kernel allows that only to a
//! process with `CAP_SYS_NICE` or an `RLIMIT_RTPRIO` of at least the
//! priority (an `audio` group with `rtprio` in `limits.conf`, as JACK
//! setups have); a desktop session without it gets `EPERM` and the
//! thread stays `SCHED_OTHER`. Asking RealtimeKit or the desktop portal
//! over D-Bus, which is how such a session grants it, is not done here.

use crate::error::{Error, Result};

/// Above normal threads and below the sound server's own (PipeWire's
/// data thread runs at 88, JACK's at 10 by default); within RealtimeKit's
/// usual cap of 20.
const FIFO_PRIORITY: libc::c_int = 10;

/// The thread runs `SCHED_FIFO` until it exits: nothing to give back.
pub(super) struct Priority;

impl Priority {
    pub(super) fn raise() -> Result<Self> {
        let param = libc::sched_param {
            sched_priority: FIFO_PRIORITY,
        };
        // SAFETY: `pthread_self` is the calling thread and `param` is a
        // live `sched_param`.
        let errno =
            unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
        if errno != 0 {
            return Err(Error::ThreadPriority {
                call: "pthread_setschedparam",
                code: errno,
            });
        }
        Ok(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The calling thread's scheduling policy and priority.
    fn scheduling() -> (libc::c_int, libc::c_int) {
        let mut policy = 0;
        let mut param = libc::sched_param { sched_priority: 0 };
        // SAFETY: both out-pointers are live for the call.
        let errno =
            unsafe { libc::pthread_getschedparam(libc::pthread_self(), &mut policy, &mut param) };
        assert_eq!(errno, 0);
        (policy, param.sched_priority)
    }

    /// Whether the kernel lets this process make a thread `SCHED_FIFO`
    /// at `FIFO_PRIORITY`: it has `CAP_SYS_NICE`, or an `RLIMIT_RTPRIO`
    /// of at least that priority. Read, not set: the limit belongs to
    /// the whole test process.
    fn may_raise() -> bool {
        const CAP_SYS_NICE: u64 = 1 << 23;
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is a live `rlimit` to read into.
        let failed = unsafe { libc::getrlimit(libc::RLIMIT_RTPRIO, &mut limit) };
        assert_eq!(failed, 0);
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let effective = status
            .lines()
            .find_map(|line| line.strip_prefix("CapEff:"))
            .map_or(0, |hex| u64::from_str_radix(hex.trim(), 16).unwrap());
        effective & CAP_SYS_NICE != 0 || limit.rlim_cur >= FIFO_PRIORITY as libc::rlim_t
    }

    /// Whichever this process is allowed (a session with no rtkit and no
    /// `rtprio` limit is not; root, or an `audio` group with the limit,
    /// is): a thread that may be raised runs `SCHED_FIFO` at the
    /// priority, and one that may not is told so and stays as it was.
    #[test]
    fn a_thread_is_raised_exactly_when_the_system_allows_it() {
        let allowed = may_raise();
        std::thread::spawn(move || {
            let before = scheduling();
            assert_eq!(before.0, libc::SCHED_OTHER);
            match Priority::raise() {
                Ok(_) => {
                    assert!(allowed, "raised with no realtime limit and no privilege");
                    assert_eq!(scheduling(), (libc::SCHED_FIFO, FIFO_PRIORITY));
                }
                Err(e) => {
                    assert_eq!(
                        e,
                        Error::ThreadPriority {
                            call: "pthread_setschedparam",
                            code: libc::EPERM,
                        }
                    );
                    assert_eq!(scheduling(), before);
                    // (A kernel with realtime group scheduling also
                    // refuses a cgroup that has no realtime budget.)
                    assert!(!allowed, "refused although the limits allow it");
                }
            }
        })
        .join()
        .unwrap();
    }
}
