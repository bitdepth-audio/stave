//! Turning the lowered program and buffer assignment into a `Schedule`.

use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use crossbeam_queue::ArrayQueue;

use super::alloc::Assignment;
use super::cluster::Clusters;
use super::layout::{DelayRecord, Layout, NodeRecord};
use super::lower::{LStep, Lowered};
use super::{CompileEnv, CompileReport, Compiled, GraphDesc, NodeId};
use crate::processors::Delay;
use crate::schedule::{Arena, BlockInfo, BufList, Cluster, DelaySlot, NodeSlot, RtCell, Step};
use crate::{PeakMeter, Schedule};

/// Everything the compiler worked out, ready to be packed.
pub(crate) struct Parts<'a> {
    pub desc: GraphDesc,
    pub prev: &'a Layout,
    pub env: &'a CompileEnv,
    pub latency: Vec<u32>,
    /// Each node's output latency (PDC arrival at its output).
    pub arrival: Vec<u32>,
    pub clusters: Clusters,
    pub lowered: Lowered,
    pub assignment: Assignment,
    pub output_latency: u32,
}

fn put(lists: &mut Vec<u32>, bufs: &[u32]) -> BufList {
    let start = lists.len() as u32;
    lists.extend_from_slice(bufs);
    BufList {
        start,
        len: bufs.len() as u32,
    }
}

/// Pack `p` into a schedule plus the layout the next compile reuses.
pub(crate) fn assemble(p: Parts) -> Compiled {
    let Parts {
        desc,
        prev,
        env,
        latency,
        arrival,
        clusters,
        lowered,
        assignment,
        output_latency,
    } = p;
    let bufs = |v: Option<usize>| v.map_or(&[][..], |v| &assignment.bufs[v][..]);

    let mut lists = Vec::new();
    let mut mix_srcs = Vec::new();
    let steps: Box<[Step]> = lowered
        .steps
        .iter()
        .map(|s| match s {
            LStep::Mix { dst, srcs } => {
                let start = mix_srcs.len() as u32;
                for &v in srcs {
                    mix_srcs.push(put(&mut lists, bufs(Some(v))));
                }
                let srcs = BufList {
                    start,
                    len: srcs.len() as u32,
                };
                Step::Mix {
                    dst: put(&mut lists, bufs(Some(*dst))),
                    srcs,
                }
            }
            LStep::Delay { delay, src, dst } => Step::Delay {
                slot: *delay as u32,
                src: put(&mut lists, bufs(Some(*src))),
                dst: put(&mut lists, bufs(Some(*dst))),
            },
            LStep::Node { node, ins, outs } => Step::Node {
                slot: *node as u32,
                ins: put(&mut lists, bufs(*ins)),
                outs: put(&mut lists, bufs(*outs)),
            },
        })
        .collect();

    let k = clusters.members.len();
    let mut succs = Vec::new();
    let cluster_table: Box<[Cluster]> = (0..k)
        .map(|c| {
            let start = succs.len() as u32;
            succs.extend(clusters.succs[c].iter().map(|&x| x as u32));
            let (a, b) = lowered.cluster_steps[c];
            Cluster {
                steps: (a as u32, b as u32),
                succs: BufList {
                    start,
                    len: clusters.succs[c].len() as u32,
                },
                preds: clusters.preds[c].len() as u32,
            }
        })
        .collect();
    let mut roots: Vec<u32> = (0..k)
        .filter(|&c| clusters.preds[c].is_empty())
        .map(|c| c as u32)
        .collect();
    // Longest-Processing-Time-First (LPT) root ordering: dispatch clusters with
    // more steps (e.g. synth/instrument chains) first so all P-cores start on
    // heavy work immediately instead of stranding a heavy cluster at the tail.
    roots.sort_by_key(|&c| {
        let (a, b) = cluster_table[c as usize].steps;
        std::cmp::Reverse(b - a)
    });
    let roots = roots.into_boxed_slice();

    let generation = prev.generation + 1;
    let mut layout = Layout {
        generation,
        nodes: HashMap::new(),
        delays: HashMap::new(),
    };
    let ids: Vec<NodeId> = desc.nodes.iter().map(|n| n.id).collect();
    let node_count = ids.len();

    let mut transfers = Vec::new();
    let slots: Box<[RtCell<NodeSlot>]> = desc
        .nodes
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            let old = prev.nodes.get(&n.id);
            let meter = old.map_or_else(|| Arc::new(PeakMeter::new()), |r| r.meter.clone());
            if n.processor.is_none() {
                transfers.push((i as u32, old.expect("validated: kept node exists").slot));
            }
            layout.nodes.insert(
                n.id,
                NodeRecord {
                    slot: i as u32,
                    latency: latency[i],
                    arrival: arrival[i],
                    meter: meter.clone(),
                },
            );
            RtCell::new(NodeSlot {
                processor: n.processor,
                events: Vec::with_capacity(env.events_per_node),
                quiet: 0,
                hushed: 0,
                seen: (false, 0),
                latency: latency[i],
                parked: n.parked,
                meter,
                faulted: false,
                degraded: u8::MAX,
            })
        })
        .collect();

    let mut delay_transfers = Vec::new();
    let delays: Box<[RtCell<DelaySlot>]> = lowered
        .delays
        .iter()
        .enumerate()
        .map(|(j, d)| {
            let key = (ids[d.from], ids[d.to]);
            let amount = d.amount as usize;
            let (line, capacity) = match prev.delays.get(&key) {
                Some(r) if r.channels == d.channels && r.capacity >= amount => {
                    delay_transfers.push((j as u32, r.slot));
                    (None, r.capacity)
                }
                _ => {
                    let line = Delay::new(d.channels, amount);
                    let cap = line.capacity();
                    (Some(Box::new(line)), cap)
                }
            };
            layout.delays.insert(
                key,
                DelayRecord {
                    slot: j as u32,
                    capacity,
                    channels: d.channels,
                },
            );
            RtCell::new(DelaySlot {
                delay: line,
                amount: d.amount,
                quiet: 0,
            })
        })
        .collect();

    let mut index: Vec<(NodeId, u32)> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i as u32))
        .collect();
    index.sort_unstable();

    let live_clusters = clusters.live.iter().filter(|&&l| l).count();
    let report = CompileReport {
        generation,
        nodes: node_count,
        clusters: k,
        live_clusters,
        buffers: assignment.count,
        delays: lowered.delays.len(),
        output_latency,
    };
    let schedule = Box::new(Schedule {
        generation,
        prev_generation: prev.generation,
        clusters: cluster_table,
        steps,
        lists: lists.into(),
        mix_srcs: mix_srcs.into(),
        succs: succs.into(),
        roots,
        slots,
        delays,
        transfers: transfers.into(),
        delay_transfers: delay_transfers.into(),
        index: index.into(),
        arena: Arena::new(assignment.count, env.max_block),
        input_bufs: bufs(lowered.input_value).into(),
        output_bufs: bufs(lowered.output_value).into(),
        counters: (0..k)
            .map(|_| crossbeam_utils::CachePadded::new(AtomicU32::new(0)))
            .collect(),
        remaining: AtomicU32::new(0),
        cost: (0..k).map(|_| AtomicU32::new(0)).collect(),
        epoch: crate::schedule::Epoch::now(),
        finished: std::sync::atomic::AtomicU64::new(0),
        queue: ArrayQueue::new(k.max(1)),
        block: RtCell::new(BlockInfo::default()),
        output_latency,
        level: stave_simd::Level::detect(),
    });
    Compiled {
        schedule,
        layout,
        report,
    }
}
