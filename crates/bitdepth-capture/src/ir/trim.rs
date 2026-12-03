//! **Trim** — where the response starts and where it disappears into
//! the noise.
//!
//! * **Onset:** the first arrival's peak. The first frame whose energy
//!   (summed over channels, so stereo timing is kept) is within
//!   `onset_db` of the overall peak marks the first arrival; the onset is
//!   where that arrival's energy stops rising. (The crossing alone lands
//!   a frame or two early, inside the band-limited pulse's own rise; the
//!   arrival's peak is where an impulse actually is.) The cut starts
//!   `preroll` frames before it.
//! * **End:** a noise-floor crossing (the first step of Lundeby's
//!   method, without its iteration: the iteration refines a decay-rate
//!   fit this does not need). The noise floor is the mean power of the
//!   window's last tenth; the response's power is followed in
//!   [`BLOCK_SECONDS`] blocks from the peak, and the end is the first
//!   block no more than [`MARGIN_DB`] above the floor. The last
//!   [`BLOCK_SECONDS`] (at most a quarter of the response) fade out on a
//!   half cosine, so the cut never clicks.

use super::passes::{energy, noise_power};
use crate::level;

/// Block length for following the decay, seconds.
pub const BLOCK_SECONDS: f64 = 0.01;
/// A block this close to the floor counts as noise, dB.
pub const MARGIN_DB: f64 = 3.0;
/// The response must peak at least this far above its noise, dB (the
/// largest of a few hundred thousand noise samples alone stands about
/// 15 dB above their mean power).
pub const MIN_SNR_DB: f64 = 25.0;

/// Where to cut, in frames of the response window.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Cut {
    pub onset: usize,
    pub start: usize,
    pub end: usize,
    /// Mean power of the noise, per channel.
    pub noise_power: f64,
    /// The largest single-channel sample power.
    pub peak_power: f64,
}

/// Find the cut in `average` (`[channel][frame]`).
pub fn find(
    average: &[Vec<f64>],
    onset_db: f64,
    preroll: usize,
    sample_rate: f64,
) -> Result<Cut, String> {
    let e = energy(average);
    let noise = noise_power(average);
    let (peak_at, peak_energy) = e
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, &v)| (i, v))
        .ok_or("ir: empty response")?;
    let peak_power = average
        .iter()
        .flat_map(|c| c.iter())
        .fold(0.0f64, |m, v| m.max(v * v));
    let snr = level::power_db(peak_power) - level::power_db(noise);
    if snr < MIN_SNR_DB {
        return Err(format!(
            "ir: no response found (peak only {snr:.1} dB above the noise): check the send, the return and the routing"
        ));
    }

    let threshold = peak_energy * 10f64.powf(-onset_db / 10.0);
    let crossing = e[..=peak_at]
        .iter()
        .position(|&v| v >= threshold)
        .unwrap_or(peak_at);
    let mut onset = crossing;
    while onset < peak_at && e[onset + 1] > e[onset] {
        onset += 1;
    }

    let channels = average.len() as f64;
    let block = ((BLOCK_SECONDS * sample_rate) as usize).max(1);
    let floor = noise * 10f64.powf(MARGIN_DB / 10.0);
    let mut end = e.len();
    let mut at = peak_at + 1;
    while at + block <= e.len() {
        let mean = e[at..at + block].iter().sum::<f64>() / (block as f64 * channels);
        if mean <= floor {
            end = at;
            break;
        }
        at += block;
    }
    Ok(Cut {
        onset,
        start: onset.saturating_sub(preroll),
        end: end.max(peak_at + 1),
        noise_power: noise,
        peak_power,
    })
}

/// The response `[start, end)` per channel, the end faded out.
pub fn cut(average: &[Vec<f64>], c: &Cut, sample_rate: f64) -> Vec<Vec<f32>> {
    let len = c.end - c.start;
    let fade = ((BLOCK_SECONDS * sample_rate) as usize).min(len / 4).max(1);
    average
        .iter()
        .map(|ch| {
            ch[c.start..c.end]
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let left = len - i;
                    let g = if left <= fade {
                        0.5 - 0.5 * (core::f64::consts::PI * left as f64 / (fade + 1) as f64).cos()
                    } else {
                        1.0
                    };
                    (v * g) as f32
                })
                .collect()
        })
        .collect()
}
