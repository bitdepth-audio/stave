//! **Clipping** on a hardware return.
//!
//! An interface's converter clips by holding one code at full scale, so
//! the sign is a *held* top: [`RUN`] or more consecutive identical
//! samples at `|x| ≥` [`THRESHOLD`]. Any sample past 1.0 counts too (a
//! float path that overshot). A loud signal that merely passes near full
//! scale — a 0 dBFS low sine spends a dozen samples within 0.1 % of its
//! peak — changes from sample to sample and is not a clip.

/// `|x|` at or above this can be part of a held run.
pub const THRESHOLD: f32 = 0.999;
/// Consecutive identical samples at the threshold that mark a clip.
pub const RUN: usize = 3;

/// The frames in held runs, and frames past 1.0, across `channels`.
pub fn clipped_frames(channels: &[Vec<f32>]) -> usize {
    channels.iter().map(|c| in_channel(c)).sum()
}

fn in_channel(x: &[f32]) -> usize {
    let mut total = 0;
    let mut i = 0;
    while i < x.len() {
        // The run of identical samples starting at i.
        let run = x[i..].iter().take_while(|&&v| v == x[i]).count().max(1);
        let held = x[i].abs() >= THRESHOLD && run >= RUN;
        if held || x[i].abs() > 1.0 {
            total += run;
        }
        i += run;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::clipped_frames;

    #[test]
    fn a_held_top_is_a_clip_a_loud_peak_is_not() {
        let touch = vec![vec![0.0, 0.9995, 0.9999, 0.9997, 0.5, -0.9995, 0.0]];
        assert_eq!(clipped_frames(&touch), 0);
        let held = vec![vec![0.0, 1.0, 1.0, 1.0, 0.2]];
        assert_eq!(clipped_frames(&held), 3);
        let over = vec![vec![0.0, 1.2, 0.0]];
        assert_eq!(clipped_frames(&over), 1);
    }
}
