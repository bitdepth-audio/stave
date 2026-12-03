//! Why a graph failed to compile. On any error the running schedule stays.

use std::fmt;

use super::NodeId;

/// A compile failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompileError {
    /// The graph has a feedback loop through this node.
    Cycle(NodeId),
    /// Two nodes share an id.
    DuplicateNode(NodeId),
    /// The same edge appears twice.
    DuplicateEdge(NodeId, NodeId),
    /// An edge, input or output names a node that is not in the graph.
    UnknownNode(NodeId),
    /// A node keeps a processor (`None`) that the running schedule lacks.
    MissingProcessor(NodeId),
    /// A node has more channels than the engine's `max_channels`.
    TooManyChannels(NodeId),
    /// An edge leaves a node with no outputs or enters one with no inputs.
    NoChannels(NodeId, NodeId),
    /// The device-input node has an edge into it.
    EdgeIntoInput(NodeId),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cycle(n) => write!(f, "feedback cycle through node {}", n.0),
            Self::DuplicateNode(n) => write!(f, "duplicate node id {}", n.0),
            Self::DuplicateEdge(a, b) => write!(f, "duplicate edge {} -> {}", a.0, b.0),
            Self::UnknownNode(n) => write!(f, "unknown node {}", n.0),
            Self::MissingProcessor(n) => write!(
                f,
                "node {} keeps a processor the running graph does not have",
                n.0
            ),
            Self::TooManyChannels(n) => write!(f, "node {} exceeds max_channels", n.0),
            Self::NoChannels(a, b) => write!(
                f,
                "edge {} -> {} connects a side with no channels",
                a.0, b.0
            ),
            Self::EdgeIntoInput(n) => write!(f, "edge into device-input node {}", n.0),
        }
    }
}

impl std::error::Error for CompileError {}
