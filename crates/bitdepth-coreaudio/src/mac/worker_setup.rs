//! A thread-start hook for engine worker pools: realtime policy plus
//! workgroup membership for the life of the calling thread.

use super::thread_policy::set_realtime_policy;
use super::workgroup::{JoinToken, Workgroup};
use crate::error::Result;
use std::cell::RefCell;

/// What the hook achieved on one thread.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerStatus {
    pub index: usize,
    pub policy: Result<()>,
    pub join: Result<()>,
}

struct WorkerState {
    status: WorkerStatus,
    // Dropped (leaving the workgroup) when the thread exits.
    _token: Option<JoinToken>,
}

thread_local! {
    static WORKER: RefCell<Option<WorkerState>> = const { RefCell::new(None) };
}

/// The hook's outcome on the calling thread, if it ran here.
pub fn current_worker_status() -> Option<WorkerStatus> {
    WORKER.with(|w| w.borrow().as_ref().map(|s| s.status.clone()))
}

pub(crate) fn make_hook(
    workgroup: Result<Workgroup>,
    period_frames: u32,
    sample_rate: f64,
) -> impl Fn(usize) + Send + Sync + 'static {
    move |index| {
        let policy = set_realtime_policy(period_frames, sample_rate);
        WORKER.with(|w| {
            // Leave any previous membership before joining again.
            w.borrow_mut().take();
            let joined = workgroup
                .as_ref()
                .map_err(Clone::clone)
                .and_then(Workgroup::join);
            let (join, token) = match joined {
                Ok(t) => (Ok(()), Some(t)),
                Err(e) => (Err(e), None),
            };
            *w.borrow_mut() = Some(WorkerState {
                status: WorkerStatus {
                    index,
                    policy,
                    join,
                },
                _token: token,
            });
        });
    }
}
