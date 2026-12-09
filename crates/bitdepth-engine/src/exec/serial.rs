//! The serial block: clusters in topological order on the calling thread.
//! Processors' fan-outs run inline.

use crate::engine::FaultCell;
use crate::schedule::{run_cluster, Scratch};
use crate::{InlinePool, Schedule};

/// Run every cluster of `s` in order on this thread, up to the first
/// that panics (which raises `fault`).
pub(crate) fn run_block(s: &Schedule, scratch: &mut Scratch, fault: &FaultCell) {
    for c in 0..s.clusters.len() {
        // SAFETY: cluster ids are topologically ordered and this is the
        // only thread running the schedule, so predecessors are done.
        unsafe { run_cluster(s, c, scratch, &InlinePool, fault) };
    }
}
