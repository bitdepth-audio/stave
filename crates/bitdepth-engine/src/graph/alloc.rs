//! Buffer assignment with reuse that stays safe under parallel execution.
//!
//! Steps are walked in schedule order (clusters topologically, steps in
//! chain order). A value takes physical buffers when produced and gives
//! them back after its last reader. A free buffer may be taken by cluster
//! `q` only if every cluster that touched it last (writer and readers) is
//! `q` itself or an ancestor of `q` — then those uses are finished before
//! `q` starts, whatever the worker interleaving. Reuse is transitive: the
//! last users' own predecessors-in-buffer were ancestors of them.

use super::lower::{LStep, Lowered};

/// Physical buffers chosen for each value, and how many exist.
pub(crate) struct Assignment {
    pub bufs: Vec<Vec<u32>>,
    pub count: usize,
}

struct Phys {
    held: bool,
    users: Vec<usize>,
}

/// Bitset of ancestor clusters for each cluster.
struct Ancestors {
    words: usize,
    bits: Vec<u64>,
}

impl Ancestors {
    fn new(preds: &[Vec<usize>]) -> Self {
        let words = preds.len().div_ceil(64).max(1);
        let mut bits = vec![0u64; preds.len() * words];
        for c in 0..preds.len() {
            for &p in &preds[c] {
                debug_assert!(p < c, "clusters are topologically ordered");
                for w in 0..words {
                    bits[c * words + w] |= bits[p * words + w];
                }
                bits[c * words + p / 64] |= 1 << (p % 64);
            }
        }
        Self { words, bits }
    }

    fn reaches(&self, q: usize, u: usize) -> bool {
        u == q || self.bits[q * self.words + u / 64] & (1 << (u % 64)) != 0
    }
}

/// Assign physical buffers to every value of `l`.
pub(crate) fn assign(l: &Lowered, cluster_preds: &[Vec<usize>]) -> Assignment {
    let anc = Ancestors::new(cluster_preds);
    let mut phys: Vec<Phys> = Vec::new();
    let mut bufs: Vec<Vec<u32>> = vec![Vec::new(); l.values.len()];

    // The device-input value is filled before any cluster runs: fresh, never shared.
    if let Some(v) = l.input_value {
        for _ in 0..l.values[v].width {
            bufs[v].push(phys.len() as u32);
            phys.push(Phys {
                held: true,
                users: Vec::new(),
            });
        }
    }

    let last_reader: Vec<Option<usize>> = l
        .values
        .iter()
        .map(|v| v.readers.iter().copied().max())
        .collect();
    let users_of = |v: usize| -> Vec<usize> {
        let val = &l.values[v];
        let mut u: Vec<usize> = val
            .producer
            .iter()
            .chain(&val.readers)
            .map(|&s| l.step_cluster[s])
            .collect();
        u.sort_unstable();
        u.dedup();
        u
    };

    for (s, step) in l.steps.iter().enumerate() {
        let q = l.step_cluster[s];
        let (reads, writes): (Vec<usize>, Option<usize>) = match step {
            LStep::Mix { dst, srcs } => (srcs.clone(), Some(*dst)),
            LStep::Delay { src, dst, .. } => (vec![*src], Some(*dst)),
            LStep::Node { ins, outs, .. } => (ins.iter().copied().collect(), *outs),
        };
        // Acquire outputs first so they never alias this step's inputs.
        if let Some(w) = writes {
            for _ in 0..l.values[w].width {
                let free = phys
                    .iter()
                    .position(|p| !p.held && p.users.iter().all(|&u| anc.reaches(q, u)));
                let b = free.unwrap_or_else(|| {
                    phys.push(Phys {
                        held: false,
                        users: Vec::new(),
                    });
                    phys.len() - 1
                });
                phys[b].held = true;
                bufs[w].push(b as u32);
            }
        }
        let mut release = |v: usize| {
            if l.values[v].pinned {
                return;
            }
            let users = users_of(v);
            for &b in &bufs[v] {
                phys[b as usize].held = false;
                phys[b as usize].users.clone_from(&users);
            }
        };
        for r in reads {
            if last_reader[r] == Some(s) {
                release(r);
            }
        }
        if let Some(w) = writes {
            if l.values[w].readers.is_empty() {
                release(w);
            }
        }
    }
    Assignment {
        bufs,
        count: phys.len(),
    }
}
