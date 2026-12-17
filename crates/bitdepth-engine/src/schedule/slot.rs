//! Per-node and per-delay runtime state held by a schedule.

use std::sync::Arc;

use crate::processors::Delay;
use crate::{Event, PeakMeter, Processor};

/// A node's processor plus the runtime state the executor keeps for it.
pub(crate) struct NodeSlot {
    /// `None` until a hand-over fills it, or if a hand-over found nothing.
    pub processor: Option<Box<dyn Processor>>,
    /// Events for the next block, sorted by frame, offset from its first
    /// frame (later ones belong to the blocks after it); capacity fixed at
    /// compile.
    pub events: Vec<Event>,
    /// Consecutive frames with silent inputs and no events.
    pub quiet: u32,
    /// Processor latency at compile time.
    pub latency: u32,
    /// Never run (see `NodeDesc::parked`).
    pub parked: bool,
    /// Consecutive frames it ran with quiet input and inaudible output
    /// (see `Processor::may_sleep`).
    pub hushed: u32,
    /// The transport this node last saw: playing, and where the next block
    /// would start if nothing moved it.
    pub seen: (bool, u64),
    pub meter: Arc<PeakMeter>,
    /// Raised before every `process` call and lowered when it returns, so
    /// it stays up on the processor that panicked: that one is never
    /// called again, and the fault it raised is blamed on its node.
    pub faulted: bool,
    /// The degradation level the processor was last told
    /// (`Processor::degrade`); `u8::MAX` before its first block.
    pub degraded: u8,
}

impl NodeSlot {
    /// Insert `e` keeping frame order; false (dropped) when full. Never
    /// allocates: insertion stays within the preallocated capacity.
    pub(crate) fn push_event(&mut self, e: Event) -> bool {
        if self.events.len() == self.events.capacity() {
            return false;
        }
        let at = self.events.partition_point(|x| x.frame <= e.frame);
        self.events.insert(at, e);
        true
    }

    /// Drop the first `due` events (the ones a block of `frames` frames
    /// consumed) and offset the rest to the next block. Never allocates.
    pub(crate) fn take_events(&mut self, due: usize, frames: usize) {
        // Most nodes have none in most blocks.
        if self.events.is_empty() {
            return;
        }
        self.events.drain(..due);
        for e in &mut self.events {
            e.frame -= frames as u32;
        }
    }
}

/// An inserted PDC delay line.
pub(crate) struct DelaySlot {
    /// `None` until a hand-over fills it.
    pub delay: Option<Box<Delay>>,
    /// Compensation in samples.
    pub amount: u32,
    /// Consecutive frames of silent input.
    pub quiet: u32,
}
