//! **analyze** — a recorded sweep capture to an impulse response.

use super::{harmonics, passes, trim, Plan};
use crate::deconvolve::{self, Inverse};
use crate::{clip, level, recording};

/// What an impulse-response capture measured.
#[derive(Clone, Debug, PartialEq)]
pub struct IrResult {
    /// The response, one channel per return channel (mono or stereo),
    /// starting `preroll_frames` before the onset.
    pub ir: Vec<Vec<f32>>,
    /// Frames of `ir` before the onset: `Options::preroll_frames`, or
    /// the band-limited pulse's precursor if longer (cutting into it
    /// would spread error across the band; about 1 ms at the defaults).
    pub preroll_frames: usize,
    /// Frames from the signal's first frame to the response's onset (the
    /// first arrival's peak) in the recording: the whole latency
    /// (interface plus device).
    pub onset_frames: usize,
    /// `onset_frames` less the interface's round trip
    /// (`Options::round_trip_frames`): the device's own latency (a
    /// mic's distance, a processor's buffering). Negative means the
    /// round trip given was too long.
    pub latency_frames: i64,
    /// The noise floor in `ir`'s scale, dBFS (mean power per channel).
    pub noise_floor_dbfs: f64,
    /// The largest sample's power over the noise floor, dB.
    pub peak_snr_db: f64,
    /// Distortion orders 2–5, energy re the linear response, dB.
    pub harmonics_db: [f64; 4],
    /// The gain [`Normalize`](super::Normalize) applied, dB.
    pub gain_db: f64,
    /// Passes averaged (1-based indices); a noisy pass is left out.
    pub passes_used: Vec<usize>,
    /// Mean error-to-signal ratio between consecutive passes over the
    /// trimmed response: the noise and time-variance floor.
    pub repeat_esr: f64,
    /// Onset drift from the first pass to the last, ppm.
    pub drift_ppm: f64,
    /// The return clipped somewhere (see the crate's clip rules).
    pub clipped: bool,
}

/// Analyze `recorded` (one `Vec` per return channel, each starting at
/// the frame the signal's first frame went out, at least the signal's
/// length).
pub fn analyze(plan: &Plan, recorded: &[Vec<f32>]) -> Result<IrResult, String> {
    let rec_len = recording::check(recorded)?;
    let sr = f64::from(plan.sample_rate());
    let options = plan.options();
    let inverse = Inverse::new(
        &plan.sweep_samples(),
        rec_len,
        plan.band(),
        deconvolve::EXACT,
        sr,
    );
    let deconvolved: Vec<Vec<f64>> = recorded.iter().map(|c| inverse.apply(c)).collect();

    let preroll = options
        .preroll_frames
        .max(deconvolve::pulse_precursor(plan.band(), sr));
    let p = passes::split(plan, &deconvolved, rec_len, preroll)?;
    let cut = trim::find(&p.average, options.onset_db, preroll, sr)?;
    // After the cut: a return with no response has no peak to drift.
    if p.drift_frames.abs() > options.max_drift_frames {
        return Err(format!(
            "clock drift: the response moves {:+.2} frames from the first pass to the last ({:+.1} ppm); \
             the interface and the device are not on one clock (sync them, or resample)",
            p.drift_frames, p.drift_ppm
        ));
    }
    let mut ir = trim::cut(&p.average, &cut, sr);
    let gain_db = options.normalize.apply(&mut ir);
    let window_start = (p.kept[0] * plan.period()) as i64 - p.margin as i64;
    let onset = cut.onset.saturating_sub(p.margin);

    Ok(IrResult {
        ir,
        preroll_frames: cut.onset - cut.start,
        onset_frames: onset,
        latency_frames: onset as i64 - options.round_trip_frames as i64,
        noise_floor_dbfs: level::power_db(cut.noise_power) + gain_db,
        peak_snr_db: level::power_db(cut.peak_power) - level::power_db(cut.noise_power),
        harmonics_db: harmonics::levels(plan, &deconvolved, window_start, &cut),
        gain_db,
        passes_used: p.kept.iter().map(|k| k + 1).collect(),
        repeat_esr: p.repeat_esr(cut.start..cut.end),
        drift_ppm: p.drift_ppm,
        clipped: clip::clipped_frames(recorded) > 0,
    })
}
