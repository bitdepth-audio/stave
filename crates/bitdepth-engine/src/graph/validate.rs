//! Checks a description and builds its adjacency lists.

use std::collections::{HashMap, HashSet};

use super::{CompileError, GraphDesc, Layout, NodeId};

/// Per-node predecessor/successor index lists
/// (predecessors in edge order, which fixes the summing order).
pub(crate) struct Adjacency {
    pub preds: Vec<Vec<usize>>,
    pub succs: Vec<Vec<usize>>,
    pub input: Option<usize>,
    pub output: Option<usize>,
}

/// Validate `desc` against the engine limits and the previous layout.
pub(crate) fn validate(
    desc: &GraphDesc,
    prev: &Layout,
    max_channels: usize,
) -> Result<Adjacency, CompileError> {
    let mut index = HashMap::with_capacity(desc.nodes.len());
    for (i, n) in desc.nodes.iter().enumerate() {
        if index.insert(n.id, i).is_some() {
            return Err(CompileError::DuplicateNode(n.id));
        }
        if n.inputs > max_channels || n.outputs > max_channels {
            return Err(CompileError::TooManyChannels(n.id));
        }
        if n.processor.is_none() && !prev.nodes.contains_key(&n.id) {
            return Err(CompileError::MissingProcessor(n.id));
        }
    }
    let find = |id: NodeId| index.get(&id).copied().ok_or(CompileError::UnknownNode(id));
    let input = desc.input.map(find).transpose()?;
    let output = desc.output.map(find).transpose()?;

    let n = desc.nodes.len();
    let (mut preds, mut succs) = (vec![Vec::new(); n], vec![Vec::new(); n]);
    let mut seen = HashSet::with_capacity(desc.edges.len());
    for e in &desc.edges {
        let (a, b) = (find(e.from)?, find(e.to)?);
        if a == b {
            return Err(CompileError::Cycle(e.from));
        }
        if !seen.insert((a, b)) {
            return Err(CompileError::DuplicateEdge(e.from, e.to));
        }
        if Some(b) == input {
            return Err(CompileError::EdgeIntoInput(e.to));
        }
        if desc.nodes[a].outputs == 0 || desc.nodes[b].inputs == 0 {
            return Err(CompileError::NoChannels(e.from, e.to));
        }
        preds[b].push(a);
        succs[a].push(b);
    }
    Ok(Adjacency {
        preds,
        succs,
        input,
        output,
    })
}
