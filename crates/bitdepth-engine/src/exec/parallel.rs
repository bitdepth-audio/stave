//! The dependency-counted block: counters, ready queue, chain hand-off.

use std::hint::spin_loop;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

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
    let mut c = first as usize;
    let pool = WorkerPool(sh);
    loop {
        // Returns whatever happens in the cluster (a panic raises the
        // fault, and a standing fault runs nothing), so the bookkeeping
        // below always counts it down: a cluster that never did would
        // leave worker 0 waiting in the device callback for ever.
        // SAFETY: caller contract / successor hand-off below.
        unsafe { run_cluster(s, c, scratch, &pool, &sh.fault) };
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
        s.remaining.fetch_sub(1, Ordering::AcqRel);
        match next {
            Some(n) => c = n,
            None => return,
        }
    }
}

/// Worker 0's side of a parallel block: reset counters, publish the
/// roots, help drain the queue and fan-out jobs, and return once every
/// cluster finished, with the time worker 0 spent waiting for the others
/// (with nothing it could take): what the block cost it beyond its own
/// work.
pub(crate) fn run_block(s: &Schedule, sh: &PoolShared, scratch: &mut Scratch) -> Duration {
    if s.clusters.is_empty() {
        return Duration::ZERO;
    }
    s.reset_counters();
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
    let mut waiting = Waiting::default();
    loop {
        if let Some(c) = s.queue.pop() {
            waiting.stop();
            // SAFETY: popped from the ready queue.
            unsafe { run_chain(s, c, scratch, sh) };
        } else if sh.fan.help() {
            waiting.stop();
        } else if s.remaining.load(Ordering::Acquire) == 0 {
            return waiting.end();
        } else {
            waiting.start();
            spin_loop();
        }
    }
}

/// Worker 0's waiting in a block, the clock read only where a wait
/// starts and ends.
#[derive(Default)]
struct Waiting {
    total: Duration,
    since: Option<Instant>,
}

impl Waiting {
    fn start(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }

    fn stop(&mut self) {
        if let Some(t) = self.since.take() {
            self.total += t.elapsed();
        }
    }

    fn end(mut self) -> Duration {
        self.stop();
        self.total
    }
}
