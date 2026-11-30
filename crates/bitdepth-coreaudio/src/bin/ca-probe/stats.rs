//! Distribution summaries for callback timing.

#[derive(Debug, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub mean: f64,
    pub p99: f64,
    pub p999: f64,
    pub max: f64,
}

/// Nearest-rank percentiles; `None` for no data.
pub fn summarize(values: &[f64]) -> Option<Summary> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let rank = |q: f64| v[((q * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1];
    Some(Summary {
        n: v.len(),
        mean: v.iter().sum::<f64>() / v.len() as f64,
        p99: rank(0.99),
        p999: rank(0.999),
        max: v[v.len() - 1],
    })
}

/// Differences between consecutive timestamps.
pub fn deltas(t: &[f64]) -> Vec<f64> {
    t.windows(2).map(|w| w[1] - w[0]).collect()
}

pub fn line(label: &str, s: Option<Summary>) -> String {
    match s {
        Some(s) => format!(
            "{label:<22} n={:<6} mean {:>8.1}  p99 {:>8.1}  p99.9 {:>8.1}  max {:>8.1} us",
            s.n, s.mean, s.p99, s.p999, s.max
        ),
        None => format!("{label:<22} (no data)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let v: Vec<f64> = (1..=1000).map(f64::from).collect();
        let s = summarize(&v).unwrap();
        assert_eq!((s.p99, s.p999, s.max), (990.0, 999.0, 1000.0));
        assert!((s.mean - 500.5).abs() < 1e-9);
        assert_eq!(summarize(&[]), None);
        assert_eq!(summarize(&[3.0]).unwrap().p999, 3.0);
    }

    #[test]
    fn consecutive_deltas() {
        assert_eq!(deltas(&[0.0, 1.5, 4.0]), vec![1.5, 2.5]);
        assert!(deltas(&[1.0]).is_empty());
    }
}
