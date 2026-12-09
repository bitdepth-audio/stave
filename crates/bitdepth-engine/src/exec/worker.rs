//! Pool worker threads.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use super::parallel::run_chain;
use super::wait::wait_for_work;
use super::PoolShared;
use crate::ftz::FlushToZero;
use crate::schedule::Scratch;

/// Spawn one thread per entry of `sh.threads`. Each runs the current
/// start hook before taking any work.
pub(crate) fn spawn(sh: &Arc<PoolShared>, max_channels: usize) -> Vec<JoinHandle<()>> {
    (0..sh.threads.len())
        .map(|i| {
            let sh = sh.clone();
            thread::Builder::new()
                .name(format!("bitdepth-worker-{}", i + 1))
                .spawn(move || {
                    let _ = sh.threads[i].set(thread::current());
                    worker_loop(&sh, i, Scratch::new(max_channels));
                })
                .expect("spawn engine worker")
        })
        .collect()
}

/// Run the start hook if its generation moved since `ran` (the last one
/// this worker ran). Worker `me` is 0-based; hooks see it 1-based.
fn rehook_if_needed(sh: &PoolShared, me: usize, ran: &mut u64) {
    let gen = sh.hook_gen.load(Ordering::Acquire);
    if gen == *ran {
        return;
    }
    let hook = sh.hook.lock().unwrap_or_else(|e| e.into_inner()).clone();
    hook(me + 1);
    *ran = gen;
    sh.hooked.fetch_add(1, Ordering::Release);
}

/// Drain ready clusters of the published schedule and help fan-out jobs,
/// then wait for more, in flush-to-zero mode throughout.
fn worker_loop(sh: &PoolShared, me: usize, mut scratch: Scratch) {
    // For the thread's life: it runs nothing but the engine's work.
    let _ftz = FlushToZero::engage();
    let mut ran = 0;
    loop {
        rehook_if_needed(sh, me, &mut ran);
        let seen = sh.work_seq.load(Ordering::Acquire);
        if sh.shutdown.load(Ordering::Relaxed) {
            return;
        }
        sh.in_block.fetch_add(1, Ordering::SeqCst);
        let p = sh.current.load(Ordering::SeqCst);
        loop {
            // SAFETY: `in_block` was raised before loading `current`, so
            // worker 0 will not retire this schedule until we lower it.
            let popped = (!p.is_null())
                .then(|| unsafe { &*p })
                .and_then(|s| s.queue.pop().map(|c| (s, c)));
            match popped {
                // SAFETY: popping `c` from the ready queue grants the
                // exclusive right to run it (its counter reached zero).
                Some((s, c)) => unsafe { run_chain(s, c, &mut scratch, sh) },
                None if sh.fan.help() => {}
                None => break,
            }
        }
        sh.in_block.fetch_sub(1, Ordering::Release);
        wait_for_work(sh, me, seen);
    }
}
