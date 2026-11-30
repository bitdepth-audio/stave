//! Kahn topological sort.

use std::collections::VecDeque;

/// Node indices in dependency order, or `Err(i)` with a node on a cycle.
/// Ties resolve in description order, so the result is deterministic.
pub(crate) fn kahn(preds: &[Vec<usize>], succs: &[Vec<usize>]) -> Result<Vec<usize>, usize> {
    let mut indeg: Vec<usize> = preds.iter().map(Vec::len).collect();
    let mut ready: VecDeque<usize> = (0..preds.len()).filter(|&i| indeg[i] == 0).collect();
    let mut order = Vec::with_capacity(preds.len());
    while let Some(u) = ready.pop_front() {
        order.push(u);
        for &v in &succs[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                ready.push_back(v);
            }
        }
    }
    if order.len() == preds.len() {
        Ok(order)
    } else {
        Err(indeg.iter().position(|&d| d > 0).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::kahn;

    #[test]
    fn orders_and_detects_cycles() {
        // 0 -> 2, 1 -> 2, 2 -> 3
        let preds = vec![vec![], vec![], vec![0, 1], vec![2]];
        let succs = vec![vec![2], vec![2], vec![3], vec![]];
        assert_eq!(kahn(&preds, &succs), Ok(vec![0, 1, 2, 3]));
        // 0 -> 1 -> 2 -> 1
        let preds = vec![vec![], vec![0, 2], vec![1]];
        let succs = vec![vec![1], vec![2], vec![1]];
        assert!(kahn(&preds, &succs).is_err());
    }
}
