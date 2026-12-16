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
    /// of the slowest input of `to`. A live edge (an armed or monitored
    /// input) is never held back: reduced latency when monitoring.
    pub(crate) fn compensation(&self, from: usize, to: usize) -> u32 {
        if self.live[from] {
            return 0;
        }
        self.at_input[to].saturating_sub(self.at_output[from])
    }
}

/// Walk `order` (topological) propagating latency and live-ness.
pub(crate) fn propagate(order: &[usize], preds: &[Vec<usize>], own: &[u32], live: &[bool]) -> Pdc {
    let n = preds.len();
    let mut p = Pdc {
        at_input: vec![0; n],
        at_output: vec![0; n],
        live: live.to_vec(),
    };
    for &v in order {
        // Inputs align to the slowest non-live input; live inputs arrive as
        // early as they can (only a node fed by nothing but live inputs
        // takes their latency).
        let quiet = preds[v]
            .iter()
            .filter(|&&u| !p.live[u])
            .map(|&u| p.at_output[u])
            .max();
        let inp = quiet
            .or_else(|| preds[v].iter().map(|&u| p.at_output[u]).max())
            .unwrap_or(0);
        p.at_input[v] = inp;
        p.at_output[v] = inp.saturating_add(own[v]);
        p.live[v] |= preds[v].iter().any(|&u| p.live[u]);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A live input (0) and a 64-sample plugin chain (1 -> 2) meet at 3.
    #[test]
    fn a_live_input_is_not_held_back_by_slower_chains() {
        let preds = vec![vec![], vec![], vec![1], vec![0, 2]];
        let own = vec![0, 0, 64, 0];
        let order = vec![0, 1, 2, 3];
        let quiet = propagate(&order, &preds, &own, &[false, false, false, false]);
        assert_eq!(
            quiet.compensation(0, 3),
            64,
            "without monitoring, the input waits for the chain"
        );
        let live = propagate(&order, &preds, &own, &[true, false, false, false]);
        assert_eq!(
            live.compensation(0, 3),
            0,
            "a monitored input is heard at once"
        );
        assert_eq!(
            live.compensation(2, 3),
            0,
            "the chain is the slowest non-live input"
        );
        assert_eq!(live.at_input[3], 64);
    }

    #[test]
    fn quiet_inputs_still_line_up_with_each_other() {
        // 0 (no latency) and 1 -> 2 (32) feed 3; 4 is live and also feeds 3.
        let preds = vec![vec![], vec![], vec![1], vec![0, 2, 4], vec![]];
        let own = vec![0, 0, 32, 0, 0];
        let p = propagate(
            &[0, 1, 2, 4, 3],
            &preds,
            &own,
            &[false, false, false, false, true],
        );
        assert_eq!(p.compensation(0, 3), 32);
        assert_eq!(p.compensation(4, 3), 0);
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(5)]
    fn pdc_equalizes_non_live_paths_on_four_node_dag() {
        // 4-node topological DAG: 0 -> 2, 1 -> 2 -> 3, 0 -> 3 (bounded latencies).
        let o0: u32 = kani::any();
        let o1: u32 = kani::any();
        let o2: u32 = kani::any();
        let o3: u32 = kani::any();
        kani::assume(o0 <= 1024 && o1 <= 1024 && o2 <= 1024 && o3 <= 1024);
        let preds = vec![vec![], vec![], vec![0, 1], vec![0, 2]];
        let own = vec![o0, o1, o2, o3];
        let p = propagate(&[0, 1, 2, 3], &preds, &own, &[false, false, false, false]);
        assert!(p.at_output[0] + p.compensation(0, 2) == p.at_input[2]);
        assert!(p.at_output[1] + p.compensation(1, 2) == p.at_input[2]);
        assert!(p.at_output[0] + p.compensation(0, 3) == p.at_input[3]);
        assert!(p.at_output[2] + p.compensation(2, 3) == p.at_input[3]);
    }
}
