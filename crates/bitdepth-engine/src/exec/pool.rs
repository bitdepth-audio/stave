//! State shared between worker 0 (the device callback) and pool workers.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use crossbeam_utils::CachePadded;

use super::fan_out::FanOut;
use super::WaitStrategy;
use crate::Schedule;

/// The start hook every pool worker runs (see [`super::ThreadHooks`]).
pub(crate) type Hook = Arc<dyn Fn(usize) + Send + Sync>;

/// The pool's shared control block.
///
/// Workers find work through `current` (the published schedule) and its
/// ready queue. `in_block` counts workers that may hold a reference to
/// the published schedule; worker 0 swaps `current` and then waits for it
/// to reach zero before retiring the old schedule (a Dekker handshake
/// under SeqCst). `work_seq` moves every time work is published.
///
/// `hook` is the start hook for generation `hook_gen`. A worker runs it
/// before taking work whenever the generation moved past the last one it
/// ran, then counts itself in `hooked`.
pub(crate) struct PoolShared {
    pub current: AtomicPtr<Schedule>,
    pub in_block: CachePadded<AtomicUsize>,
    pub work_seq: CachePadded<AtomicU64>,
    pub shutdown: AtomicBool,
    /// Per pool worker: parked (or about to park) waiting for work.
    pub sleeping: Box<[CachePadded<AtomicBool>]>,
    /// Per pool worker: its thread handle, for unpark.
    pub threads: Box<[OnceLock<Thread>]>,
    pub wait: WaitStrategy,
    /// Last block period in nanoseconds (scales spin windows).
    pub period_ns: AtomicU64,
    /// The fan-out job slot processors' `TaskPool::run` publishes into.
    pub fan: FanOut,
    /// The current start hook. Locked only off the audio path: by
    /// `rehook`, and by a worker about to run a new generation's hook.
    pub hook: Mutex<Hook>,
    pub hook_gen: AtomicU64,
    /// Workers that ran the current generation's hook.
    pub hooked: AtomicUsize,
}

impl PoolShared {
    /// Control block for `workers` pool threads (not counting worker 0).
    pub(crate) fn new(workers: usize, wait: WaitStrategy, hook: Hook) -> Self {
        Self {
            current: AtomicPtr::new(std::ptr::null_mut()),
            in_block: CachePadded::new(AtomicUsize::new(0)),
            work_seq: CachePadded::new(AtomicU64::new(0)),
            shutdown: AtomicBool::new(false),
            sleeping: (0..workers)
                .map(|_| CachePadded::new(AtomicBool::new(false)))
                .collect(),
            threads: (0..workers).map(|_| OnceLock::new()).collect(),
            wait,
            period_ns: AtomicU64::new(0),
            fan: FanOut::new(),
            hook: Mutex::new(hook),
            hook_gen: AtomicU64::new(1),
            hooked: AtomicUsize::new(0),
        }
    }

    /// Whether every worker ran the current start hook.
    pub(crate) fn hooks_done(&self) -> bool {
        self.hooked.load(Ordering::Acquire) == self.threads.len()
    }

    /// Install `hook` as a new generation, wake every worker and wait
    /// until each has run it. Call only while no block runs. Waits for
    /// the previous generation first, so `hooked` counts one generation.
    pub(crate) fn rehook(&self, hook: Hook) {
        self.wait_hooked();
        *self.hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
        self.hooked.store(0, Ordering::SeqCst);
        self.hook_gen.fetch_add(1, Ordering::SeqCst);
        self.wake_all();
        self.wait_hooked();
    }

    fn wait_hooked(&self) {
        while !self.hooks_done() {
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Bump the work sequence and unpark every worker.
    fn wake_all(&self) {
        self.work_seq.fetch_add(1, Ordering::SeqCst);
        for t in self.threads.iter().filter_map(OnceLock::get) {
            t.unpark();
        }
    }

    /// Announce `n` new ready items: bump the sequence, and with a parking
    /// strategy wake up to `n` sleeping workers. Never allocates.
    pub(crate) fn signal(&self, n: usize) {
        self.work_seq.fetch_add(1, Ordering::SeqCst);
        if !self.wait.parks() {
            return;
        }
        let mut left = n;
        for (flag, thread) in self.sleeping.iter().zip(self.threads.iter()) {
            if left == 0 {
                break;
            }
            if flag.load(Ordering::SeqCst) && flag.swap(false, Ordering::SeqCst) {
                if let Some(t) = thread.get() {
                    t.unpark();
                }
                left -= 1;
            }
        }
    }

    /// Tell every worker to exit and wake them all.
    pub(crate) fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.wake_all();
    }

    /// Publish `s` and wait until no worker can still hold the previous one.
    pub(crate) fn publish(&self, s: *mut Schedule) {
        self.current.store(s, Ordering::SeqCst);
        while self.in_block.load(Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
        }
    }
}
