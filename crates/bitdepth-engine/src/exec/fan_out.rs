//! Fan-out jobs: a processor's [`TaskPool::run`] served by the engine's
//! worker pool (the CLAP `thread-pool` backend).
//!
//! The pool has one job slot. A worker calling `run` claims it, publishes
//! its task function, task count and a fresh epoch, wakes the pool and
//! then claims task indices itself alongside any idle worker. A second
//! concurrent caller (another processor on another worker, or a task that
//! fans out again) finds the slot taken and runs its own tasks inline:
//! always correct, never waits on the slot, and costs only parallelism
//! when two fan-outs overlap.

use std::hint::spin_loop;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use crossbeam_utils::CachePadded;

use super::PoolShared;
use crate::{InlinePool, TaskPool};

/// The task function as a caller passes it to `run`.
type TaskFn<'a> = &'a (dyn Fn(u32) + Sync + 'a);

/// Largest task count a published job carries; bigger batches run inline.
const MAX_TASKS: u32 = u16::MAX as u32;

/// `ctl` layout: epoch in the high 32 bits, task count in bits 16..32,
/// next unclaimed index in bits 0..16.
fn pack(epoch: u64, tasks: u32, next: u32) -> u64 {
    (epoch << 32) | (u64::from(tasks) << 16) | u64::from(next)
}

fn tasks_next(ctl: u64) -> (u32, u32) {
    (((ctl >> 16) & 0xffff) as u32, (ctl & 0xffff) as u32)
}

/// The pool's one fan-out job slot.
///
/// Claiming a task is one CAS on `ctl` that advances the next index of
/// the current epoch. A claim succeeds only while the job has unclaimed
/// tasks, and the owner cannot finish (and so cannot reuse the slot or
/// drop its task function) until every claimed task reports done. So a
/// thread that wins a claim holds a task function that stays alive until
/// it reports that task done.
///
/// A task that panics is caught where it ran and still counted, so no
/// helper dies of it and the owner never unwinds past a task function
/// helpers still hold; the job's remaining tasks are counted without
/// being run, and once every task is counted the owner's `run` panics in
/// its place, inside the `process` call that asked for the fan-out.
pub(crate) struct FanOut {
    /// Held by the worker whose job is in the slot.
    owner: CachePadded<AtomicBool>,
    /// Epoch, task count and next index (see [`pack`]).
    ctl: CachePadded<AtomicU64>,
    /// The owner's task function: points at a `TaskFn` on its stack.
    func: AtomicPtr<TaskFn<'static>>,
    /// Tasks finished by helpers, plus the owner's own count at the end.
    done: CachePadded<AtomicU32>,
    /// A task of the job in the slot panicked.
    panicked: AtomicBool,
}

impl FanOut {
    pub(crate) fn new() -> Self {
        Self {
            owner: CachePadded::new(AtomicBool::new(false)),
            ctl: CachePadded::new(AtomicU64::new(0)),
            func: AtomicPtr::new(std::ptr::null_mut()),
            done: CachePadded::new(AtomicU32::new(0)),
            panicked: AtomicBool::new(false),
        }
    }

    /// Run one task of the job in the slot, keeping its panic for the
    /// owner. Once a task of the job has panicked the ones not yet started
    /// are skipped (and counted all the same): the job is lost, and every
    /// further panic would run the process's panic hook on an audio thread.
    fn task(&self, task: impl FnOnce()) {
        if self.panicked.load(Ordering::Acquire) {
            return;
        }
        if catch_unwind(AssertUnwindSafe(task)).is_err() {
            self.panicked.store(true, Ordering::Release);
        }
    }

    /// Run `f(0..tasks)` with help from other workers, calling `wake(n)`
    /// once the job is published so up to `n` waiting workers come and
    /// help. Returns when every task is done, or panics then if one of
    /// them did. Never allocates or locks.
    pub(crate) fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync), wake: impl FnOnce(usize)) {
        if tasks <= 1
            || tasks > MAX_TASKS
            || self
                .owner
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            InlinePool.run(tasks, f);
            return;
        }
        let local: TaskFn = f;
        // Lifetime erased: helpers dereference it only after winning a
        // claim, and this call does not return until every claim is done.
        self.func.store(
            (&raw const local).cast::<TaskFn<'static>>().cast_mut(),
            Ordering::Release,
        );
        self.done.store(0, Ordering::Relaxed);
        let epoch = ((self.ctl.load(Ordering::Relaxed) >> 32) + 1) & 0xffff_ffff;
        self.ctl.store(pack(epoch, tasks, 0), Ordering::SeqCst);
        wake(tasks as usize - 1);
        let mut mine = 0;
        while let Some((i, _)) = self.claim() {
            self.task(|| f(i));
            mine += 1;
        }
        self.done.fetch_add(mine, Ordering::AcqRel);
        while self.done.load(Ordering::Acquire) != tasks {
            spin_loop();
        }
        let panicked = self.panicked.swap(false, Ordering::AcqRel);
        self.owner.store(false, Ordering::Release);
        assert!(!panicked, "a fan-out task panicked");
    }

    /// Run unclaimed tasks of the published job, if any. True if this
    /// thread ran at least one.
    pub(crate) fn help(&self) -> bool {
        let mut ran = false;
        while let Some((i, p)) = self.claim() {
            // SAFETY: the claim was won, so `p` is the live job's task
            // function and its owner waits for this task's `done` (counted
            // below, panic or not) before returning.
            self.task(|| unsafe { (*p)(i) });
            self.done.fetch_add(1, Ordering::Release);
            ran = true;
        }
        ran
    }

    /// Claim the next unclaimed index of the published job, with the
    /// job's task function.
    ///
    /// The function pointer is read after `ctl` and before the CAS. If it
    /// belongs to a later job, that job's owner stored it after observing
    /// this job fully done (Acquire on `func` carries that), so `ctl` has
    /// moved past the value read and the CAS fails.
    fn claim(&self) -> Option<(u32, *const TaskFn<'static>)> {
        loop {
            let c = self.ctl.load(Ordering::Acquire);
            let (tasks, next) = tasks_next(c);
            if next >= tasks {
                return None;
            }
            let p = self.func.load(Ordering::Acquire);
            if self
                .ctl
                .compare_exchange_weak(c, c + 1, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                return Some((next, p));
            }
        }
    }
}

/// The [`TaskPool`] processors see when running on a parallel engine:
/// fan-outs go to the pool's job slot. With no pool workers (a 1-worker
/// engine) every task runs inline.
///
/// Built per cluster run from the worker's `&PoolShared` and handed to
/// processors only through [`crate::ProcessContext::pool`], so it cannot
/// be reached outside a `process` call.
pub(crate) struct WorkerPool<'a>(pub &'a PoolShared);

impl TaskPool for WorkerPool<'_> {
    fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) {
        let sh = self.0;
        if sh.workers == 0 {
            InlinePool.run(tasks, f);
        } else {
            sh.fan.run(tasks, f, |n| sh.parker.wake(n.min(sh.workers)));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use super::{pack, tasks_next, FanOut};

    #[test]
    fn ctl_round_trips() {
        let c = pack(0xffff_ffff, 300, 299);
        assert_eq!(tasks_next(c), (300, 299));
        assert_eq!(tasks_next(c + 1), (300, 300));
        assert_eq!(c >> 32, 0xffff_ffff);
    }

    #[test]
    fn helpers_and_owner_run_each_task_once() {
        let fan = Arc::new(FanOut::new());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let helpers: Vec<_> = (0..3)
            .map(|_| {
                let (fan, stop) = (fan.clone(), stop.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        fan.help();
                    }
                })
            })
            .collect();
        let hits: Vec<AtomicU32> = (0..64).map(|_| AtomicU32::new(0)).collect();
        for _ in 0..2000 {
            fan.run(
                64,
                &|i| {
                    hits[i as usize].fetch_add(1, Ordering::Relaxed);
                },
                |_| {},
            );
        }
        stop.store(true, Ordering::Relaxed);
        for h in helpers {
            h.join().unwrap();
        }
        assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 2000));
    }

    /// A task that panics on a helper: the helper lives, the tasks not
    /// yet started are counted without being run, the owner's `run`
    /// panics once all are counted (inside its processor's `process`,
    /// where the engine's fault guard is), and the slot is free for the
    /// next job.
    #[test]
    fn a_task_that_panics_on_a_helper_panics_the_owners_run_and_ends_the_job() {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        let fan = Arc::new(FanOut::new());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let helpers: Vec<_> = (0..3)
            .map(|_| {
                let (fan, stop) = (fan.clone(), stop.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        fan.help();
                    }
                })
            })
            .collect();
        let owner = std::thread::current().id();
        let ran = AtomicU32::new(0);
        let job = |_| {
            ran.fetch_add(1, Ordering::Relaxed);
            if std::thread::current().id() == owner {
                // Held until a helper's panic is on record, so the owner
                // cannot run the whole job before a helper takes a task.
                while !fan.panicked.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
            } else {
                panic!("the test's task panics on a helper");
            }
        };
        let result = catch_unwind(AssertUnwindSafe(|| fan.run(64, &job, |_| {})));
        assert!(result.is_err(), "the owner never heard of the panic");
        // At most the task each of the four threads had started before the
        // panic was on record.
        let ran = ran.load(Ordering::Relaxed);
        assert!((1..=4).contains(&ran), "{ran} of 64 tasks ran");
        let again = AtomicU32::new(0);
        fan.run(
            64,
            &|_| {
                again.fetch_add(1, Ordering::Relaxed);
            },
            |_| {},
        );
        assert_eq!(again.load(Ordering::Relaxed), 64);
        stop.store(true, Ordering::Relaxed);
        for h in helpers {
            h.join().expect("a helper died of a task's panic");
        }
    }
}
