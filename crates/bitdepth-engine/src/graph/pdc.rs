//! Full-graph latency propagation and live-ness propagation.

/// Per-node latency at the input (after alignment) and output, and the
/// propagated live flag.
pub(crate) struct Pdc {
    /// Latency every input of the node is aligned to (max over inputs).
    pub at_input: Vec<u32>,
    /// `at_input + own latency`.
    pub at_output: Vec<u32>,
    /// Live if marked live or fed by a live node.
    pub live: Vec<bool>,
}

impl Pdc {
    /// Compensation the edge `from → to` needs: how far `from` runs ahead
    /// of the slowest input of `to`.
    pub(crate) fn compensation(&self, from: usize, to: usize) -> u32 {
        self.at_input[to] - self.at_output[from]
    }
}

/// Walk `order` (topological) propagating latency and live-ness.
pub(crate) fn propagate(order: &[usize], preds: &[Vec<usize>], own: &[u32], live: &[bool]) -> Pdc {
    let n = preds.len();
    let mut p = Pdc { at_input: vec![0; n], at_output: vec![0; n], live: live.to_vec() };
    for &v in order {
        let inp = preds[v].iter().map(|&u| p.at_output[u]).max().unwrap_or(0);
        p.at_input[v] = inp;
        p.at_output[v] = inp.saturating_add(own[v]);
        p.live[v] |= preds[v].iter().any(|&u| p.live[u]);
    }
    p
}
