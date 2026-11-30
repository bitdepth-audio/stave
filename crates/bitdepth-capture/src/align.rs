//! **Alignment** — remove a measured latency from a recording.

/// The recording with its first `latency` frames removed, cut to `len`
/// frames per channel, so frame `n` of the result is the response to
/// frame `n` of the signal. Fails if the recording stops before `latency
/// + len` (a short recording is reported, never padded).
pub fn shift(recorded: &[Vec<f32>], latency: usize, len: usize) -> Result<Vec<Vec<f32>>, String> {
    let need = latency + len;
    recorded
        .iter()
        .enumerate()
        .map(|(ch, c)| {
            c.get(latency..need).map(<[f32]>::to_vec).ok_or_else(|| {
                format!(
                    "recording channel {ch} has {} frames; the signal plus the {latency}-frame latency needs {need} (record longer)",
                    c.len()
                )
            })
        })
        .collect()
}
