//! The graph description the UI side builds and submits.

use crate::Processor;

/// A node's identity, stable across recompiles. Processor instances and
/// delay-line state follow the id from one schedule to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u64);

/// One node: its channel counts, live flag and processor.
pub struct NodeDesc {
    pub id: NodeId,
    /// Input channels.
    pub inputs: usize,
    /// Output channels.
    pub outputs: usize,
    /// Armed or monitored. Live-ness propagates to everything downstream.
    pub live: bool,
    /// Kept but never run: the processor stays loaded (and is handed
    /// across recompiles) at no CPU cost; its outputs read as silence.
    pub parked: bool,
    /// A new processor, or `None` to keep the instance the running
    /// schedule already has for this id.
    pub processor: Option<Box<dyn Processor>>,
}

/// A connection from `from`'s outputs to `to`'s inputs. Input channel `c`
/// of `to` reads output channel `c % outputs(from)`; several edges into
/// one node are summed (after PDC alignment).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Edge {
    pub from: NodeId,
    pub to: NodeId,
}

/// A whole graph: nodes, edges, and which nodes meet the device.
#[derive(Default)]
pub struct GraphDesc {
    pub nodes: Vec<NodeDesc>,
    pub edges: Vec<Edge>,
    /// Node whose inputs receive the device inputs (it may have no edges in).
    pub input: Option<NodeId>,
    /// Node whose outputs go to the device outputs.
    pub output: Option<NodeId>,
}

impl GraphDesc {
    /// An empty graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a node with a new processor.
    pub fn add(&mut self, id: NodeId, inputs: usize, outputs: usize, processor: impl Processor + 'static) -> &mut Self {
        self.add_boxed(id, inputs, outputs, Some(Box::new(processor)))
    }

    /// Add a node with an optional boxed processor (`None` keeps the running one).
    pub fn add_boxed(&mut self, id: NodeId, inputs: usize, outputs: usize, processor: Option<Box<dyn Processor>>) -> &mut Self {
        self.nodes.push(NodeDesc { id, inputs, outputs, live: false, parked: false, processor });
        self
    }

    /// Add a node that keeps the processor the running schedule has for `id`.
    pub fn keep(&mut self, id: NodeId, inputs: usize, outputs: usize) -> &mut Self {
        self.add_boxed(id, inputs, outputs, None)
    }

    /// Mark node `id` live (armed or monitored).
    pub fn set_live(&mut self, id: NodeId, live: bool) -> &mut Self {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == id) {
            n.live = live;
        }
        self
    }

    /// Park node `id`: keep its processor loaded without running it.
    pub fn park(&mut self, id: NodeId) -> &mut Self {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == id) {
            n.parked = true;
        }
        self
    }

    /// Connect `from` → `to`.
    pub fn connect(&mut self, from: NodeId, to: NodeId) -> &mut Self {
        self.edges.push(Edge { from, to });
        self
    }

    /// Set the node that receives device inputs.
    pub fn set_input(&mut self, id: NodeId) -> &mut Self {
        self.input = Some(id);
        self
    }

    /// Set the node that feeds device outputs.
    pub fn set_output(&mut self, id: NodeId) -> &mut Self {
        self.output = Some(id);
        self
    }
}
