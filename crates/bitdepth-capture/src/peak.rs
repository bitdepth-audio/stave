//! **Peak** — the largest value of a non-negative curve, at sample and
//! sub-sample precision.

/// The largest value of `x` and where it is: `(index, fractional
/// position, value)`. The fractional position fits a parabola through the
/// peak and its two neighbours (exact for a symmetric lobe sampled off
/// centre, to within a few hundredths of a sample for a band-limited
/// pulse). `None` for an empty slice.
pub fn locate(x: &[f64]) -> Option<(usize, f64, f64)> {
    let (i, &v) = x.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    let mut frac = i as f64;
    if i > 0 && i + 1 < x.len() {
        let (l, r) = (x[i - 1], x[i + 1]);
        let den = l - 2.0 * v + r;
        if den < 0.0 {
            frac += (0.5 * (l - r) / den).clamp(-0.5, 0.5);
        }
    }
    Some((i, frac, v))
}

#[cfg(test)]
mod tests {
    use super::locate;

    #[test]
    fn finds_an_off_centre_parabola_exactly() {
        let x: Vec<f64> = (0..9).map(|i| 10.0 - (i as f64 - 4.3).powi(2)).collect();
        let (i, frac, _) = locate(&x).unwrap();
        assert_eq!(i, 4);
        assert!((frac - 4.3).abs() < 1e-9);
    }
}
