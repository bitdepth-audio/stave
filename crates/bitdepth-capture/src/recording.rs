//! **Recording** — the checks every returned recording passes first.

/// The common length of the channels, or why they are unusable.
pub fn check(recorded: &[Vec<f32>]) -> Result<usize, String> {
    let first = recorded.first().ok_or("recording has no channels")?;
    if recorded.iter().any(|c| c.len() != first.len()) {
        return Err("recording channels differ in length".into());
    }
    if recorded.iter().flatten().any(|v| !v.is_finite()) {
        return Err("recording contains NaN or infinite samples".into());
    }
    Ok(first.len())
}
