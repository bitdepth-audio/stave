//! Steps and clusters: the instructions a schedule is made of.

/// A run of indices in one of the schedule's flat lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BufList {
    pub start: u32,
    pub len: u32,
}

/// One instruction inside a cluster.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    /// Sum the source buffer lists into `dst` (fan-in, or channel
    /// remapping). Destination channel `c` reads source channel
    /// `c % source_width`. `srcs` is a range of `Schedule::mix_srcs`.
    Mix { dst: BufList, srcs: BufList },
    /// Run PDC delay `slot` from `src` into `dst`.
    Delay {
        slot: u32,
        src: BufList,
        dst: BufList,
    },
    /// Run node `slot`'s processor from `ins` into `outs`.
    Node {
        slot: u32,
        ins: BufList,
        outs: BufList,
    },
}

/// A schedulable unit: a serial chain of nodes (a track, a bus) run by
/// one worker, start to finish.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cluster {
    /// Range of `Schedule::steps`.
    pub steps: (u32, u32),
    /// Range of `Schedule::succs`.
    pub succs: BufList,
    /// Number of distinct predecessor clusters.
    pub preds: u32,
    /// On the live (armed/monitored) path; otherwise render-ahead capable.
    pub live: bool,
}
