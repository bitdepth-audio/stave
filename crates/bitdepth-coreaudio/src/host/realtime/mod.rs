//! Realtime scheduling for the threads that render: the host's stream
//! threads and the engine's workers. Each asks the system once and keeps
//! what it got until it exits; `mmcss` and `sched` say what that is on
//! Windows and Linux.

#[cfg(windows)]
mod mmcss;
#[cfg(windows)]
use mmcss::Priority;

#[cfg(target_os = "linux")]
mod sched;
#[cfg(target_os = "linux")]
use sched::Priority;

use crate::error::{Error, Result};
use crate::worker_status::WorkerStatus;
use std::cell::RefCell;

thread_local! {
    /// The calling thread's realtime priority, given back when it exits.
    static PRIORITY: RefCell<Option<Priority>> = const { RefCell::new(None) };
    static STATUS: RefCell<Option<WorkerStatus>> = const { RefCell::new(None) };
}

/// Gives the calling thread the host's realtime priority for the rest of
/// its life. The hosts schedule by priority, not by deadline, so the
/// period is not used. A thread that has it keeps it; one that was
/// refused asks again.
pub fn set_realtime_policy(_period_frames: u32, _sample_rate: f64) -> Result<()> {
    PRIORITY.with(|p| {
        let mut held = p.borrow_mut();
        if held.is_none() {
            *held = Some(Priority::raise()?);
        }
        Ok(())
    })
}

/// What asking achieved on the calling thread, if a stream asked here:
/// on an engine worker (`index` from 1) and, unlike on macOS where the
/// device owns it, on the stream's callback threads (`index` 0). `join`
/// is always [`Error::Unsupported`]: the hosts have no workgroups.
pub fn current_worker_status() -> Option<WorkerStatus> {
    STATUS.with(|s| s.borrow().clone())
}

/// Ask for realtime priority on the calling thread, render thread
/// `index`, and record the answer for [`current_worker_status`]. May
/// allocate and make system calls: a thread calls it before its first
/// block, not in every one.
pub(crate) fn raise(index: usize) {
    let policy = set_realtime_policy(0, 0.0);
    STATUS.with(|s| {
        *s.borrow_mut() = Some(WorkerStatus {
            index,
            policy,
            join: Err(Error::Unsupported),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_reports_what_it_was_given_and_asking_again_changes_nothing() {
        let (first, again, direct) = std::thread::spawn(|| {
            assert_eq!(current_worker_status(), None);
            raise(3);
            let first = current_worker_status().expect("raise ran here");
            raise(3);
            let again = current_worker_status().expect("raise ran here");
            (first, again, set_realtime_policy(64, 48_000.0))
        })
        .join()
        .unwrap();
        assert_eq!(first.index, 3);
        assert_eq!(first.join, Err(Error::Unsupported));
        assert_eq!(again, first);
        assert_eq!(direct, first.policy);
        // No other thread sees it.
        assert_eq!(current_worker_status(), None);
    }
}
