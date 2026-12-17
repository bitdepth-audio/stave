//! The dependency-counted block: counters, ready queue, chain hand-off.

use std::hint::spin_loop;
use std::sync::atomic::Ordering;
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use super::fan_out::WorkerPool;
use super::PoolShared;
use crate::schedule::{run_cluster, Scratch};
use crate::Schedule;

/// Run cluster `first`, then keep running one newly ready successor on
/// this thread while pushing the rest to the ready queue.
///
/// # Safety
/// The caller holds the right to run `first` (it was popped from the
/// ready queue or handed over by a finishing predecessor) and `s` stays
/// alive for the call.
pub(crate) unsafe fn run_chain(s: &Schedule, first: u32, scratch: &mut Scratch, sh: &PoolShared) {
    // SAFETY: caller contract.
    unsafe { run_chain_until(s, first, scratch, sh, None) };
}

/// A cluster whose last run took less than this may have been asleep (an
/// instrument with nothing to play), and may cost anything when it wakes:
/// the callback thread leaves it to the pool.
const KNOWN: Duration = Duration::from_micros(5);

/// When worker 0 may start clusters, and when it must be back.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Window {
    /// It starts no cluster after this.
    pub until: Instant,
    /// It must be back by this.
    pub deadline: Instant,
}

/// Whether worker 0, at `now`, should run cluster `c` in `w`: it is
/// still inside the window, the cluster's last run was real work (see
/// [`KNOWN`]), and that cost and a quarter more fits before the deadline.
fn fits(s: &Schedule, c: usize, now: Instant, w: Window) -> bool {
    let cost = Duration::from_nanos(u64::from(s.cost[c].load(Ordering::Relaxed)));
    now < w.until && cost >= KNOWN && now + cost + cost / 4 < w.deadline
}

/// [`run_chain`], for worker 0 in a [`Window`] when one is given: a cluster that does not [`fit`](fits) is handed to the
/// ready queue (waking a worker for it) and the chain returns false.
/// True once the chain ran out. Every worker records each cluster's cost
/// as it runs it.
///
/// # Safety
/// As [`run_chain`].
unsafe fn run_chain_until(
    s: &Schedule,
    first: u32,
    scratch: &mut Scratch,
    sh: &PoolShared,
    window: Option<Window>,
) -> bool {
    let mut c = first as usize;
    let pool = WorkerPool(sh);
    loop {
        let began = Instant::now();
        if window.is_some_and(|w| !fits(s, c, began, w)) {
            // Capacity is the cluster count; `c` is not queued.
            let _ = s.queue.push(c as u32);
            sh.parker.wake(1);
            return false;
        }
        // Returns whatever happens in the cluster (a panic raises the
        // fault, and a standing fault runs nothing), so the bookkeeping
        // below always counts it down: a cluster that never did would
        // leave worker 0 waiting in the device callback for ever.
        // SAFETY: caller contract / successor hand-off below.
        unsafe { run_cluster(s, c, scratch, &pool, &sh.fault) };
        let took = began.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32;
        s.cost[c].store(took, Ordering::Relaxed);
        let succ = s.clusters[c].succs;
        let mut next = None;
        let mut pushed = 0;
        for &n in &s.succs[succ.start as usize..(succ.start + succ.len) as usize] {
            if s.counters[n as usize].fetch_sub(1, Ordering::AcqRel) == 1 {
                if next.is_none() {
                    next = Some(n as usize);
                } else {
                    // Capacity is the cluster count; each cluster is queued once per block.
                    let _ = s.queue.push(n);
                    pushed += 1;
                }
            }
        }
        if pushed > 0 {
            sh.parker.wake(pushed);
        }
        if s.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            s.mark_finished();
        }
        match next {
            Some(n) => c = n,
            None => return true,
        }
    }
}

/// Worker 0's side of a parallel block: reset counters, publish the
/// roots, help drain the queue and fan-out jobs, and return once every
/// cluster finished.
pub(crate) fn run_block(s: &Schedule, sh: &PoolShared, scratch: &mut Scratch) {
    s.reset_counters();
    if s.clusters.is_empty() {
        s.mark_finished();
        return;
    }
    if let Some((&first, rest)) = s.roots.split_first() {
        for &r in rest {
            let _ = s.queue.push(r);
        }
        if !rest.is_empty() {
            sh.parker.wake(rest.len());
        }
        // Worker 0 runs the heaviest root directly without a queue round-trip.
        // SAFETY: `first` has zero predecessors and was not pushed to `s.queue`.
        unsafe { run_chain(s, first, scratch, sh) };
    }
    loop {
        if let Some(c) = s.queue.pop() {
            // SAFETY: popped from the ready queue.
            unsafe { run_chain(s, c, scratch, sh) };
        } else if sh.fan.help() {
            continue;
        } else if s.remaining.load(Ordering::Acquire) == 0 {
            return;
        } else {
            spin_loop();
        }
    }
}

/// Start a block without taking part in it: reset the counters, queue
/// every root and wake the pool. The pool workers run the whole block
/// (every queued cluster wakes one, so they need no help to finish it);
/// [`block_done`] says when they have. Needs at least one pool worker.
pub(crate) fn launch_block(s: &Schedule, sh: &PoolShared) {
    debug_assert!(sh.workers > 0, "a block left to no workers never ends");
    s.reset_counters();
    if s.clusters.is_empty() {
        s.mark_finished();
        return;
    }
    for &r in s.roots.iter() {
        // Capacity is the cluster count.
        let _ = s.queue.push(r);
    }
    sh.parker.wake(s.roots.len());
}

/// Worker 0's side of a block on the device path: launch it on the pool,
/// help with it in `w` (see [`help`]) and wait for it until the window's
/// deadline. True if the block finished; false leaves it running on
/// the pool, to be checked with [`block_done`] before anything else
/// touches the schedule.
pub(crate) fn run_block_until(
    s: &Schedule,
    sh: &PoolShared,
    scratch: &mut Scratch,
    w: Window,
) -> bool {
    launch_block(s, sh);
    help(s, sh, scratch, w);
    loop {
        if block_done(s) {
            return true;
        }
        if Instant::now() >= w.deadline {
            return false;
        }
        spin_loop();
    }
}

/// Worker 0 helps a launched block in `w`: it runs ready clusters that
/// [`fit`](fits) and returns at the first that does not, when nothing is
/// ready, or at the end of the window. A plug-in's cost can
/// still jump past the estimate from one block to the next; a cluster
/// that ran as if asleep is never taken, so an instrument waking into a
/// heavy patch is not one of those.
pub(crate) fn help(s: &Schedule, sh: &PoolShared, scratch: &mut Scratch, w: Window) {
    while Instant::now() < w.until && !block_done(s) {
        match s.queue.pop() {
            Some(c) => {
                // SAFETY: popped from the ready queue.
                let ran_out = unsafe { run_chain_until(s, c, scratch, sh, Some(w)) };
                if !ran_out {
                    return;
                }
            }
            None if sh.fan.help() => {}
            None => return,
        }
    }
}

/// Whether every cluster of the block in `s` has finished (Acquire: their
/// writes are visible).
pub(crate) fn block_done(s: &Schedule) -> bool {
    s.remaining.load(Ordering::Acquire) == 0
}
