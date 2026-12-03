//! **Passes** — the N sweeps' linear responses, cut from the
//! deconvolution, screened, measured for drift, and averaged.

use super::Plan;
use crate::deconvolve::at;
use crate::peak;

/// A pass whose noise floor is this far above the median is dropped.
pub const OUTLIER_DB: f64 = 6.0;
/// The window stops before the next pass's harmonic of this order.
pub const HARMONIC_GUARD: u32 = 10;
/// The noise floor is measured over this last fraction of the window.
pub const NOISE_FRACTION: f64 = 0.1;

/// The passes' responses, `[pass][channel][frame]`, each one window
/// long from `margin` frames before its pass's start (frame `margin` =
/// the sweep's first frame went out; the margin leaves room for the
/// pre-roll of a response with no latency at all).
pub struct Passes {
    pub margin: usize,
    /// Indices (0-based) of the passes kept.
    pub kept: Vec<usize>,
    pub responses: Vec<Vec<Vec<f64>>>,
    /// The mean of the kept passes, `[channel][frame]`.
    pub average: Vec<Vec<f64>>,
    /// The response peak's movement from the first kept pass to the
    /// last, frames, and as ppm of the time between them.
    pub drift_frames: f64,
    pub drift_ppm: f64,
}

/// Cut, screen, measure and average. `deconvolved` is one deconvolution
/// per channel; `recorded` the recording's length in frames; `margin`
/// the frames kept before each pass's start.
pub fn split(
    plan: &Plan,
    deconvolved: &[Vec<f64>],
    recorded: usize,
    margin: usize,
) -> Result<Passes, String> {
    let window = window_len(plan, recorded)? + margin;
    let all: Vec<Vec<Vec<f64>>> = (0..plan.options().repetitions)
        .map(|k| {
            let start = (k * plan.period()) as i64 - margin as i64;
            deconvolved
                .iter()
                .map(|d| (start..start + window as i64).map(|t| at(d, t)).collect())
                .collect()
        })
        .collect();

    let noise: Vec<f64> = all.iter().map(|p| noise_power(p)).collect();
    let mut sorted = noise.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    let limit = median * 10f64.powf(OUTLIER_DB / 10.0);
    let kept: Vec<usize> = (0..all.len()).filter(|&k| noise[k] <= limit).collect();
    let responses: Vec<Vec<Vec<f64>>> = kept.iter().map(|&k| all[k].clone()).collect();

    let first = peak_position(&responses[0]);
    let last = peak_position(&responses[responses.len() - 1]);
    let span = (kept[kept.len() - 1] - kept[0]) * plan.period();
    let drift_frames = if span > 0 { last - first } else { 0.0 };
    let drift_ppm = if span > 0 {
        drift_frames / span as f64 * 1e6
    } else {
        0.0
    };
    let channels = deconvolved.len();
    let mut average = vec![vec![0.0f64; window]; channels];
    for pass in &responses {
        for (acc, ch) in average.iter_mut().zip(pass) {
            acc.iter_mut().zip(ch).for_each(|(a, v)| *a += v);
        }
    }
    let scale = 1.0 / responses.len() as f64;
    average.iter_mut().flatten().for_each(|v| *v *= scale);
    Ok(Passes {
        margin,
        kept,
        responses,
        average,
        drift_frames,
        drift_ppm,
    })
}

impl Passes {
    /// The mean error-to-signal ratio between consecutive kept passes
    /// over `range`: how far one pass is from the next (noise and
    /// time variance), as a fraction of the response's energy.
    pub fn repeat_esr(&self, range: core::ops::Range<usize>) -> f64 {
        let pairs = self.responses.windows(2);
        let n = pairs.len().max(1) as f64;
        pairs
            .map(|w| {
                let (mut err, mut sig) = (0.0, 0.0);
                for (a, b) in w[0].iter().zip(&w[1]) {
                    for t in range.clone() {
                        err += (a[t] - b[t]).powi(2);
                        sig += a[t] * a[t];
                    }
                }
                if sig > 0.0 {
                    err / sig
                } else {
                    0.0
                }
            })
            .sum::<f64>()
            / n
    }
}

/// The mean power of the window's last [`NOISE_FRACTION`], across
/// channels.
pub fn noise_power(channels: &[Vec<f64>]) -> f64 {
    let len = channels[0].len();
    let from = len - ((len as f64 * NOISE_FRACTION) as usize).max(1);
    let sum: f64 = channels
        .iter()
        .flat_map(|c| &c[from..])
        .map(|v| v * v)
        .sum();
    sum / ((len - from) * channels.len()) as f64
}

/// Energy across channels, frame by frame.
pub fn energy(channels: &[Vec<f64>]) -> Vec<f64> {
    (0..channels[0].len())
        .map(|t| channels.iter().map(|c| c[t] * c[t]).sum())
        .collect()
}

fn peak_position(channels: &[Vec<f64>]) -> f64 {
    peak::locate(&energy(channels)).map_or(0.0, |p| p.1)
}

/// The response window: the tail (plus whatever the recording runs past
/// the signal), but never into the next pass's harmonics up to
/// [`HARMONIC_GUARD`].
fn window_len(plan: &Plan, recorded: usize) -> Result<usize, String> {
    if recorded < plan.len() {
        return Err(format!(
            "recording has {recorded} frames; the signal is {} (record the whole signal and its tail)",
            plan.len()
        ));
    }
    let sr = f64::from(plan.sample_rate());
    let guard = (plan.sweep().harmonic_offset(HARMONIC_GUARD) * sr).ceil() as usize;
    let tail = plan.period() - plan.sweep_frames() + (recorded - plan.len());
    let window = tail.min(plan.period().saturating_sub(guard));
    if window < 64 {
        return Err(
            "ir: the response window is under 64 frames (lengthen the tail or the sweep)".into(),
        );
    }
    Ok(window)
}
