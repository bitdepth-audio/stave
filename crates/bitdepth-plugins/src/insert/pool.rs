//! The engine's task pool, lent to a hosted plugin.

/// The engine's [`bitdepth_engine::TaskPool`] as stave-host's
/// [`stave_host::realtime::TaskPool`], so a CLAP `thread-pool` request
/// runs on the engine's workers. Both contracts are the same: run
/// `f(0..tasks)`, the caller taking part, `false` if nothing ran.
pub struct PoolBridge<'a>(pub &'a dyn bitdepth_engine::TaskPool);

impl stave_host::realtime::TaskPool for PoolBridge<'_> {
    fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) -> bool {
        self.0.run(tasks, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use stave_host::realtime::TaskPool;

    #[test]
    fn runs_every_task_on_the_engine_pool() {
        let hits = AtomicU32::new(0);
        let bridge = PoolBridge(&bitdepth_engine::InlinePool);
        assert!(bridge.run(7, &|_| {
            hits.fetch_add(1, Ordering::Relaxed);
        }));
        assert_eq!(hits.load(Ordering::Relaxed), 7);
    }
}
