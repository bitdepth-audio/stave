//! Task pool a processor can fan work out to (the seam for CLAP `thread-pool`).

/// Runs `tasks` independent tasks, calling `f(i)` once for each `i` in
/// `0..tasks`, and returns when all are done. The calling worker
/// participates. Returns `false` if the pool could not run them.
///
/// Processors reach a pool only through [`crate::ProcessContext::pool`].
/// On a parallel engine idle workers help; a fan-out made while another
/// is in flight (a second processor, or a task fanning out again) runs
/// inline on its caller. Serial and 1-worker engines run every batch
/// inline. Tasks run concurrently and in no particular order.
pub trait TaskPool: Sync {
    /// Run `f(0..tasks)` and wait for completion.
    fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) -> bool;
}

/// A pool that runs every task inline on the calling worker, in order:
/// what a serial engine gives its processors.
#[derive(Clone, Copy, Debug, Default)]
pub struct InlinePool;

impl TaskPool for InlinePool {
    fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) -> bool {
        for i in 0..tasks {
            f(i);
        }
        true
    }
}
