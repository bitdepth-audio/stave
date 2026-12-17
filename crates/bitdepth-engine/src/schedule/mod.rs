//! The compiled, immutable schedule the audio thread executes.
//!
//! A schedule is built off the audio thread by [`crate::compile`] and
//! never changes shape afterwards. Its mutable runtime parts — buffers,
//! processor slots, dependency counters, the ready queue — are touched
//! only under the executor's rules: a cluster's data by the one worker
//! running it, everything else by worker 0 between blocks.

mod adopt;
mod arena;
mod cell;
mod run;
mod scratch;
mod slot;
mod step;

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use std::time::Instant as Epoch;
#[cfg(target_arch = "wasm32")]
pub(crate) use web_time::Instant as Epoch;

use crossbeam_queue::ArrayQueue;
use crossbeam_utils::CachePadded;

pub(crate) use arena::Arena;
pub(crate) use cell::RtCell;
pub(crate) use run::run_cluster;
pub(crate) use scratch::Scratch;
pub(crate) use slot::{DelaySlot, NodeSlot};
pub(crate) use step::{BufList, Cluster, Step};

use crate::{NodeId, Transport};

/// Per-block values worker 0 writes before publishing a block.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BlockInfo {
    pub frames: usize,
    pub transport: Transport,
    /// How hard the engine is degrading (see `Processor::degrade`).
    pub degrade: crate::degrade::Level,
}

/// A compiled graph ready to run: clusters of steps over a buffer arena.
pub struct Schedule {
    pub(crate) generation: u64,
    pub(crate) prev_generation: u64,
    pub(crate) clusters: Box<[Cluster]>,
    pub(crate) steps: Box<[Step]>,
    /// Flat buffer-index lists that `BufList`s point into.
    pub(crate) lists: Box<[u32]>,
    /// Source lists of mix steps (`Step::Mix::srcs` ranges index this).
    pub(crate) mix_srcs: Box<[BufList]>,
    /// Successor cluster indices (`Cluster::succs` ranges index this).
    pub(crate) succs: Box<[u32]>,
    /// Clusters with no predecessors.
    pub(crate) roots: Box<[u32]>,
    pub(crate) slots: Box<[RtCell<NodeSlot>]>,
    pub(crate) delays: Box<[RtCell<DelaySlot>]>,
    /// (new slot, old slot) processor hand-overs from the previous schedule.
    pub(crate) transfers: Box<[(u32, u32)]>,
    /// (new, old) PDC delay-line hand-overs from the previous schedule.
    pub(crate) delay_transfers: Box<[(u32, u32)]>,
    /// NodeId → slot, sorted by id.
    pub(crate) index: Box<[(NodeId, u32)]>,
    pub(crate) arena: Arena,
    /// Buffers the device inputs are copied into each block.
    pub(crate) input_bufs: Box<[u32]>,
    /// Buffers copied to the device outputs each block.
    pub(crate) output_bufs: Box<[u32]>,
    pub(crate) counters: Box<[CachePadded<AtomicU32>]>,
    pub(crate) remaining: AtomicU32,
    /// Each cluster's time the last time it ran, nanoseconds (saturating):
    /// the callback thread takes a cluster only if it should fit.
    pub(crate) cost: Box<[AtomicU32]>,
    /// When the last block's last cluster finished, nanoseconds after
    /// `epoch` (written by the worker that finished it).
    pub(crate) epoch: Epoch,
    pub(crate) finished: AtomicU64,
    pub(crate) queue: ArrayQueue<u32>,
    pub(crate) block: RtCell<BlockInfo>,
    pub(crate) output_latency: u32,
    /// The instruction set the clusters' steps run at, found where the
    /// schedule is compiled (off the audio thread).
    pub(crate) level: stave_simd::Level,
}

impl Schedule {
    /// Compile generation (1 for the first schedule a handle submits).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Latency at the output node, in samples (what to report to the device).
    pub fn output_latency(&self) -> u32 {
        self.output_latency
    }

    /// Slot of node `id`, if it is in this schedule.
    pub(crate) fn slot_of(&self, id: NodeId) -> Option<u32> {
        self.index
            .binary_search_by_key(&id, |e| e.0)
            .ok()
            .map(|i| self.index[i].1)
    }

    /// The node in slot `slot`.
    pub(crate) fn node_of(&self, slot: u32) -> Option<NodeId> {
        self.index.iter().find(|e| e.1 == slot).map(|e| e.0)
    }

    /// The buffer indices a list names.
    #[inline]
    pub(crate) fn list(&self, l: BufList) -> &[u32] {
        &self.lists[l.start as usize..(l.start + l.len) as usize]
    }

    /// Note that the block's last cluster has just finished.
    pub(crate) fn mark_finished(&self) {
        let ns = self.epoch.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        self.finished.store(ns, Ordering::Release);
    }

    /// When the last block finished (see [`Self::mark_finished`]).
    pub(crate) fn finished_at(&self) -> Epoch {
        self.epoch + std::time::Duration::from_nanos(self.finished.load(Ordering::Acquire))
    }

    /// Reset dependency counters and the remaining count for a new block.
    /// Called by worker 0 before it pushes the roots.
    pub(crate) fn reset_counters(&self) {
        for (c, cl) in self.counters.iter().zip(self.clusters.iter()) {
            c.store(cl.preds, Ordering::Relaxed);
        }
        self.remaining
            .store(self.clusters.len() as u32, Ordering::Relaxed);
    }
}
