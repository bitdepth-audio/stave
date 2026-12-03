//! The compiler entry point: `GraphDesc` + previous `Layout` → `Schedule`.

use super::assemble::{assemble, Parts};
use super::layout::Layout;
use super::lower::{lower, Shape};
use super::{alloc, cluster, pdc, topo, validate, CompileError, GraphDesc};
use crate::Schedule;

/// Engine settings the compiler needs.
#[derive(Clone, Copy, Debug)]
pub struct CompileEnv {
    pub sample_rate: f64,
    pub max_block: usize,
    pub max_channels: usize,
    /// Event capacity preallocated per node per block.
    pub events_per_node: usize,
}

/// Facts about a compiled schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompileReport {
    pub generation: u64,
    pub nodes: usize,
    pub clusters: usize,
    pub live_clusters: usize,
    /// Channel buffers after reuse.
    pub buffers: usize,
    /// PDC delay nodes inserted.
    pub delays: usize,
    /// Latency at the output node, in samples.
    pub output_latency: u32,
}

/// A compiled schedule, the layout to compile the next one against, and a report.
pub struct Compiled {
    pub schedule: Box<Schedule>,
    pub layout: Layout,
    pub report: CompileReport,
}

/// Compile `desc` against the previous schedule's layout.
///
/// Runs off the audio thread: it allocates freely and prepares new
/// processors. Nodes given `processor: None` keep their running instance,
/// handed over at the swap. On error nothing changes and the running
/// schedule keeps playing.
pub fn compile(
    mut desc: GraphDesc,
    prev: &Layout,
    env: &CompileEnv,
) -> Result<Compiled, CompileError> {
    let adj = validate::validate(&desc, prev, env.max_channels)?;
    let order =
        topo::kahn(&adj.preds, &adj.succs).map_err(|i| CompileError::Cycle(desc.nodes[i].id))?;

    let mut latency = Vec::with_capacity(desc.nodes.len());
    for n in desc.nodes.iter_mut() {
        latency.push(match n.processor.as_mut() {
            Some(p) => {
                p.prepare(env.sample_rate, env.max_block);
                p.latency()
            }
            None => prev.nodes[&n.id].latency,
        });
    }
    let live: Vec<bool> = desc.nodes.iter().map(|n| n.live).collect();
    let pdc = pdc::propagate(&order, &adj.preds, &latency, &live);
    let clusters = cluster::build(&order, &adj.preds, &adj.succs, &pdc.live);
    let inputs: Vec<usize> = desc.nodes.iter().map(|n| n.inputs).collect();
    let outputs: Vec<usize> = desc.nodes.iter().map(|n| n.outputs).collect();
    let shape = Shape {
        inputs: &inputs,
        outputs: &outputs,
        preds: &adj.preds,
        input: adj.input,
        output: adj.output,
    };
    let lowered = lower(&shape, &clusters, &pdc);
    let assignment = alloc::assign(&lowered, &clusters.preds);
    let output_latency = adj.output.map_or(0, |o| pdc.at_output[o]);
    let arrival = pdc.at_output;

    Ok(assemble(Parts {
        desc,
        prev,
        env,
        latency,
        arrival,
        clusters,
        lowered,
        assignment,
        output_latency,
    }))
}
