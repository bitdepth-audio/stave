//! The engine's worker pool, as a plugin borrows it during `process`.

/// Workers that run a batch of tasks for a plugin (CLAP `thread-pool`).
///
/// `run` calls `f(i)` exactly once for every `i` in `0..tasks`, spread
/// over the pool, and returns only when all of them have finished. The
/// calling thread (the engine worker that is running the plugin) takes
/// part in the work: the call blocks, so a pool that only queued the
/// tasks could deadlock waiting on its own busy worker.
///
/// It returns `false` when it ran nothing (no room, already inside a
/// batch): the plugin then does the work itself, as CLAP requires. It
/// must not allocate or block on anything but the batch's completion.
pub trait TaskPool: Sync {
    fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) -> bool;
}

/// Runs every task on the calling thread: correct, never parallel. For
/// tests and for engines without a pool that still want plugins to
/// take their threaded path.
#[derive(Copy, Clone, Debug, Default)]
pub struct InlinePool;

impl TaskPool for InlinePool {
    fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) -> bool {
        (0..tasks).for_each(f);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn inline_pool_runs_each_task_once() {
        let hits: Vec<AtomicU32> = (0..5).map(|_| AtomicU32::new(0)).collect();
        assert!(InlinePool.run(5, &|i| {
            hits[i as usize].fetch_add(1, Ordering::Relaxed);
        }));
        assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 1));
    }
}
