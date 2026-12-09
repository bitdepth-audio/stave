//! State shared between worker 0 (the device callback) and pool workers.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_utils::CachePadded;

use super::fan_out::FanOut;
use super::parker::Parker;
use crate::engine::FaultCell;
use crate::Schedule;

/// How long [`PoolShared::rehook`] gives the workers to run a start hook
/// (thread policy and workgroup calls: microseconds) before it panics.
const HOOKS_WITHIN: Duration = Duration::from_secs(10);

/// The start hook every pool worker runs (see [`super::ThreadHooks`]).
pub(crate) type Hook = Arc<dyn Fn(usize) + Send + Sync>;

/// The pool's shared control block.
///
/// Workers find work through `current` (the published schedule) and its
/// ready queue. `in_block` counts workers that may hold a reference to
/// the published schedule; worker 0 swaps `current` and then waits for it
/// to reach zero before retiring the old schedule (a Dekker handshake
/// under SeqCst). `parker`'s sequence moves every time work is published.
///
/// `hook` is the start hook for generation `hook_gen`. A worker runs it
/// before taking work whenever the generation moved past the last one it
/// ran, then counts itself in `hooked`.
pub(crate) struct PoolShared {
    pub current: AtomicPtr<Schedule>,
    pub in_block: CachePadded<AtomicUsize>,
    /// The work sequence and the workers asleep on it.
    pub parker: Parker,
    /// Pool threads, not counting worker 0.
    pub workers: usize,
    pub shutdown: AtomicBool,
    /// The engine's fault: raised by the worker that catches a panic,
    /// read by every worker before it runs a cluster.
    pub fault: Arc<FaultCell>,
    /// The fan-out job slot processors' `TaskPool::run` publishes into.
    pub fan: FanOut,
    /// The current start hook. Locked only off the audio path: by
    /// `rehook`, and by a worker about to run a new generation's hook.
    pub hook: Mutex<Hook>,
    pub hook_gen: AtomicU64,
    /// Workers that ran the current generation's hook.
    pub hooked: AtomicUsize,
    /// Nanoseconds the pool threads spent taking work since worker 0
    /// last asked ([`Self::take_busy`]).
    pub busy: CachePadded<AtomicU64>,
}

impl PoolShared {
    /// Control block for `workers` pool threads (not counting worker 0).
    pub(crate) fn new(workers: usize, hook: Hook, fault: Arc<FaultCell>) -> Self {
        Self {
            current: AtomicPtr::new(std::ptr::null_mut()),
            in_block: CachePadded::new(AtomicUsize::new(0)),
            parker: Parker::new(workers),
            workers,
            shutdown: AtomicBool::new(false),
            fault,
            fan: FanOut::new(),
            hook: Mutex::new(hook),
            hook_gen: AtomicU64::new(1),
            hooked: AtomicUsize::new(0),
            busy: CachePadded::new(AtomicU64::new(0)),
        }
    }

    /// The time the pool threads spent taking work since the last call
    /// (a worker adds a stretch when it runs out of work, so one that
    /// ends as the block does may be counted with the next).
    pub(crate) fn take_busy(&self) -> Duration {
        Duration::from_nanos(self.busy.swap(0, Ordering::Relaxed))
    }

    /// Whether every worker ran the current start hook.
    pub(crate) fn hooks_done(&self) -> bool {
        self.hooked.load(Ordering::Acquire) == self.workers
    }

    /// Install `hook` as a new generation, wake every worker and wait
    /// until each has run it. Call only while no block runs. Waits for
    /// the previous generation first, so `hooked` counts one generation.
    ///
    /// # Panics
    /// If the workers have not all run a generation's hook within
    /// [`HOOKS_WITHIN`]: one of them is stuck or dead, and waiting longer
    /// would hang the device switch without a word.
    pub(crate) fn rehook(&self, hook: Hook) {
        self.wait_hooked(HOOKS_WITHIN);
        self.install(hook);
        self.wait_hooked(HOOKS_WITHIN);
    }

    /// Make `hook` the next generation and wake every worker. The
    /// generation moves before the sequence: a worker reads them in the
    /// other order (see `worker_loop`), so it cannot sleep through one.
    pub(super) fn install(&self, hook: Hook) {
        *self.hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
        self.hooked.store(0, Ordering::SeqCst);
        self.hook_gen.fetch_add(1, Ordering::SeqCst);
        self.parker.wake_all();
    }

    fn wait_hooked(&self, within: Duration) {
        const STEP: Duration = Duration::from_micros(200);
        // Slept time, not a clock: at least `within` has passed at the panic.
        let mut waited = Duration::ZERO;
        while !self.hooks_done() {
            assert!(
                waited < within,
                "{} of {} engine workers ran their start hook within {within:?}",
                self.hooked.load(Ordering::Acquire),
                self.workers,
            );
            std::thread::sleep(STEP);
            waited += STEP;
        }
    }

    /// Tell every worker to exit and wake them all.
    pub(crate) fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.parker.wake_all();
    }

    /// Publish `s` and wait until no worker can still hold the previous one.
    pub(crate) fn publish(&self, s: *mut Schedule) {
        self.current.store(s, Ordering::SeqCst);
        while self.in_block.load(Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::PoolShared;
    use crate::engine::FaultCell;

    /// One worker that never starts: the wait says so instead of hanging.
    #[test]
    #[should_panic(expected = "0 of 1 engine workers ran their start hook within 20ms")]
    fn waiting_for_hooks_that_never_run_panics() {
        PoolShared::new(1, Arc::new(|_| {}), Arc::new(FaultCell::new()))
            .wait_hooked(Duration::from_millis(20));
    }
}
