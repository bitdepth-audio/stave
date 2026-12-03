//! Grouping serial chains into clusters, and the cluster dependency graph.

/// Clusters in topological order (cluster ids increase along every edge).
pub(crate) struct Clusters {
    /// Cluster of each node.
    pub of: Vec<usize>,
    /// Nodes of each cluster, in chain order.
    pub members: Vec<Vec<usize>>,
    /// Distinct predecessor clusters of each cluster.
    pub preds: Vec<Vec<usize>>,
    /// Distinct successor clusters of each cluster.
    pub succs: Vec<Vec<usize>>,
    pub live: Vec<bool>,
}

/// A node joins its predecessor's cluster when the link is a plain serial
/// hop — it has one input, the predecessor has one output — and both
/// sides agree on live-ness, so the live/ahead partition stays clean.
pub(crate) fn build(
    order: &[usize],
    preds: &[Vec<usize>],
    succs: &[Vec<usize>],
    live: &[bool],
) -> Clusters {
    let n = preds.len();
    let mut c = Clusters {
        of: vec![0; n],
        members: Vec::new(),
        preds: Vec::new(),
        succs: Vec::new(),
        live: Vec::new(),
    };
    for &v in order {
        let chain = match preds[v].as_slice() {
            [u] if succs[*u].len() == 1 && live[*u] == live[v] => Some(c.of[*u]),
            _ => None,
        };
        let id = chain.unwrap_or_else(|| {
            c.members.push(Vec::new());
            c.live.push(live[v]);
            c.members.len() - 1
        });
        c.of[v] = id;
        c.members[id].push(v);
    }
    let k = c.members.len();
    c.preds = vec![Vec::new(); k];
    c.succs = vec![Vec::new(); k];
    for v in 0..n {
        for &u in &preds[v] {
            let (a, b) = (c.of[u], c.of[v]);
            if a != b {
                c.preds[b].push(a);
                c.succs[a].push(b);
            }
        }
    }
    for l in c.preds.iter_mut().chain(c.succs.iter_mut()) {
        l.sort_unstable();
        l.dedup();
    }
    c
}
