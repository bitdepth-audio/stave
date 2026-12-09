//! Pool worker threads.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use super::parallel::run_chain;
use super::PoolShared;
use crate::ftz::FlushToZero;
use crate::schedule::Scratch;

/// Spawn `sh.workers` threads. Each runs the current
/// start hook before taking any work.
pub(crate) fn spawn(sh: &Arc<PoolShared>, max_channels: usize) -> Vec<JoinHandle<()>> {
    (0..sh.workers)
        .map(|i| {
            let sh = sh.clone();
            thread::Builder::new()
                .name(format!("bitdepth-worker-{}", i + 1))
                .spawn(move || {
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
        // The sequence before the hook generation: `install` moves the
        // generation and then the sequence. Read the other way round, a
        // new generation landing between the two reads was missed (old
        // generation, new sequence) and the worker slept on it.
        let seen = sh.parker.seq();
        rehook_if_needed(sh, me, &mut ran);
        if sh.shutdown.load(Ordering::Relaxed) {
            return;
        }
        sh.in_block.fetch_add(1, Ordering::SeqCst);
        let p = sh.current.load(Ordering::SeqCst);
        // This stretch of work, if it turns out to be one.
        let (began, mut worked) = (Instant::now(), false);
        loop {
            // SAFETY: `in_block` was raised before loading `current`, so
            // worker 0 will not retire this schedule until we lower it.
            let popped = (!p.is_null())
                .then(|| unsafe { &*p })
                .and_then(|s| s.queue.pop().map(|c| (s, c)));
            match popped {
                Some((s, c)) => {
                    // SAFETY: popping `c` from the ready queue grants the
                    // exclusive right to run it (its counter reached zero).
                    unsafe { run_chain(s, c, &mut scratch, sh) };
                    worked = true;
                }
                None if sh.fan.help() => worked = true,
                None => break,
            }
        }
        if worked {
            let stretch = began.elapsed().as_nanos() as u64;
            sh.busy.fetch_add(stretch, Ordering::Relaxed);
        }
        sh.in_block.fetch_sub(1, Ordering::Release);
        sh.parker.wait(seen);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::sync::{Arc, Weak};
    use std::time::Duration;

    use super::{spawn, PoolShared};
    use crate::engine::FaultCell;

    /// A generation installed after a worker read the generation and
    /// before it parks is run. The first hook is that window held open:
    /// it runs on the worker, after the worker's read of the generation,
    /// and installs the second (as `rehook` does, but without waiting for
    /// the hook it is called from).
    #[test]
    fn a_hook_installed_while_a_worker_is_between_its_reads_is_run() {
        let (ran, second_ran) = mpsc::channel();
        let sh = Arc::new_cyclic(|sh: &Weak<PoolShared>| {
            let sh = sh.clone();
            let first = move |_| {
                let ran = ran.clone();
                let second = move |_| ran.send(()).expect("the test waits for this");
                sh.upgrade().expect("the pool").install(Arc::new(second));
            };
            PoolShared::new(1, Arc::new(first), Arc::new(FaultCell::new()))
        });
        let workers = spawn(&sh, 2);
        let heard = second_ran.recv_timeout(Duration::from_secs(20));
        sh.stop();
        heard.expect("the worker slept through the second hook");
        for w in workers {
            w.join().unwrap();
        }
    }
}
