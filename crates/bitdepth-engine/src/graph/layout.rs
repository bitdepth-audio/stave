//! What the last submitted schedule holds, so the next compile can reuse it.

use std::collections::HashMap;
use std::sync::Arc;

use super::NodeId;
use crate::PeakMeter;

/// The compiler's memory of the previous schedule: where each node's
/// processor and each PDC delay line live, so a recompile can hand them
/// over by id instead of creating new ones.
#[derive(Default)]
pub struct Layout {
    pub(crate) generation: u64,
    pub(crate) nodes: HashMap<NodeId, NodeRecord>,
    pub(crate) delays: HashMap<(NodeId, NodeId), DelayRecord>,
}

/// Where a node's processor sits in the previous schedule.
pub(crate) struct NodeRecord {
    pub slot: u32,
    pub latency: u32,
    /// Latency at the node's output: how far it lags the timeline.
    pub arrival: u32,
    pub meter: Arc<PeakMeter>,
}

/// Where the PDC delay on edge (from, to) sits in the previous schedule.
pub(crate) struct DelayRecord {
    pub slot: u32,
    pub capacity: usize,
    pub channels: usize,
}

impl Layout {
    /// Generation of the schedule this layout describes (0 = none yet).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Record a new latency for node `id` (after a reconfigure).
    pub(crate) fn set_latency(&mut self, id: NodeId, latency: u32) {
        if let Some(r) = self.nodes.get_mut(&id) {
            r.latency = latency;
        }
    }

    /// How many samples node `id`'s output lags the timeline (the
    /// latency of the slowest path into it plus its own), if the last
    /// schedule has it. Offline renders trim this much from a tap.
    pub fn arrival(&self, id: NodeId) -> Option<u32> {
        self.nodes.get(&id).map(|r| r.arrival)
    }

    /// Node `id`'s own reported latency, samples (not counting the paths
    /// into it), if the last schedule has it. Follows reconfigures.
    pub fn latency(&self, id: NodeId) -> Option<u32> {
        self.nodes.get(&id).map(|r| r.latency)
    }

    /// The peak meter of node `id`, if the last schedule has it.
    pub fn meter(&self, id: NodeId) -> Option<&Arc<PeakMeter>> {
        self.nodes.get(&id).map(|r| &r.meter)
    }

    /// The nodes of the last schedule whose meter has counted blocks that
    /// were not finite, each with its count
    /// ([`PeakMeter::non_finite`]), in no particular order.
    pub fn non_finite(&self) -> impl Iterator<Item = (NodeId, u32)> + '_ {
        self.nodes.iter().filter_map(|(&id, r)| {
            let blocks = r.meter.non_finite();
            (blocks > 0).then_some((id, blocks))
        })
    }
}
