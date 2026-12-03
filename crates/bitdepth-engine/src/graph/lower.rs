//! Lowering clusters to steps over symbolic values (before buffer assignment).

use super::cluster::Clusters;
use super::pdc::Pdc;

/// Index into `Lowered::values`.
pub(crate) type ValueId = usize;

/// A set of `width` channel buffers written by one step and read by others.
pub(crate) struct Value {
    pub width: usize,
    /// Producing step; `None` for the device-input value (filled before any cluster).
    pub producer: Option<usize>,
    /// Steps that read it.
    pub readers: Vec<usize>,
    /// Never released: the device output must survive to the block's end.
    pub pinned: bool,
}

/// A step over values.
pub(crate) enum LStep {
    Mix {
        dst: ValueId,
        srcs: Vec<ValueId>,
    },
    Delay {
        delay: usize,
        src: ValueId,
        dst: ValueId,
    },
    Node {
        node: usize,
        ins: Option<ValueId>,
        outs: Option<ValueId>,
    },
}

/// A PDC delay inserted on edge `from → to`.
pub(crate) struct DelayPlan {
    pub from: usize,
    pub to: usize,
    pub amount: u32,
    pub channels: usize,
}

/// The lowered program: steps in cluster order, and the values they use.
pub(crate) struct Lowered {
    pub steps: Vec<LStep>,
    pub step_cluster: Vec<usize>,
    pub cluster_steps: Vec<(usize, usize)>,
    pub values: Vec<Value>,
    pub delays: Vec<DelayPlan>,
    pub input_value: Option<ValueId>,
    pub output_value: Option<ValueId>,
}

/// Graph facts the lowering needs.
pub(crate) struct Shape<'a> {
    pub inputs: &'a [usize],
    pub outputs: &'a [usize],
    pub preds: &'a [Vec<usize>],
    pub input: Option<usize>,
    pub output: Option<usize>,
}

impl Lowered {
    fn value(&mut self, width: usize) -> ValueId {
        self.values.push(Value {
            width,
            producer: None,
            readers: Vec::new(),
            pinned: false,
        });
        self.values.len() - 1
    }

    fn push(&mut self, step: LStep, cluster: usize) {
        let s = self.steps.len();
        let (reads, writes): (Vec<ValueId>, Option<ValueId>) = match &step {
            LStep::Mix { dst, srcs } => (srcs.clone(), Some(*dst)),
            LStep::Delay { src, dst, .. } => (vec![*src], Some(*dst)),
            LStep::Node { ins, outs, .. } => (ins.iter().copied().collect(), *outs),
        };
        for r in reads {
            self.values[r].readers.push(s);
        }
        if let Some(w) = writes {
            self.values[w].producer = Some(s);
        }
        self.steps.push(step);
        self.step_cluster.push(cluster);
    }
}

/// Emit each cluster's steps: PDC delays and a mix at fan-in (or channel
/// remap), then the node itself. A single same-width input is read in place.
pub(crate) fn lower(g: &Shape, clusters: &Clusters, pdc: &Pdc) -> Lowered {
    let mut l = Lowered {
        steps: Vec::new(),
        step_cluster: Vec::new(),
        cluster_steps: Vec::new(),
        values: Vec::new(),
        delays: Vec::new(),
        input_value: None,
        output_value: None,
    };
    let mut out_of: Vec<Option<ValueId>> = vec![None; g.inputs.len()];
    for (c, members) in clusters.members.iter().enumerate() {
        let first = l.steps.len();
        for &v in members {
            let ins = if Some(v) == g.input {
                let id = l.value(g.inputs[v]);
                l.values[id].pinned = true;
                l.input_value = Some(id);
                Some(id)
            } else if g.inputs[v] == 0 {
                None
            } else if let Some(u) = in_place(g, v) {
                out_of[u]
            } else {
                let mut srcs = Vec::with_capacity(g.preds[v].len());
                for &u in &g.preds[v] {
                    let src = out_of[u].expect("edge source has outputs (validated)");
                    let amount = pdc.compensation(u, v);
                    if amount == 0 {
                        srcs.push(src);
                        continue;
                    }
                    l.delays.push(DelayPlan {
                        from: u,
                        to: v,
                        amount,
                        channels: g.outputs[u],
                    });
                    let dst = l.value(g.outputs[u]);
                    l.push(
                        LStep::Delay {
                            delay: l.delays.len() - 1,
                            src,
                            dst,
                        },
                        c,
                    );
                    srcs.push(dst);
                }
                let dst = l.value(g.inputs[v]);
                l.push(LStep::Mix { dst, srcs }, c);
                Some(dst)
            };
            let outs = (g.outputs[v] > 0).then(|| l.value(g.outputs[v]));
            l.push(LStep::Node { node: v, ins, outs }, c);
            if Some(v) == g.output {
                if let Some(o) = outs {
                    l.values[o].pinned = true;
                }
                l.output_value = outs;
            }
            out_of[v] = outs;
        }
        l.cluster_steps.push((first, l.steps.len()));
    }
    l
}

/// The single predecessor of `v` if its width matches (read in place, no mix).
fn in_place(g: &Shape, v: usize) -> Option<usize> {
    match g.preds[v].as_slice() {
        [u] if g.outputs[*u] == g.inputs[v] => Some(*u),
        _ => None,
    }
}
