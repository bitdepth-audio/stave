//! **analyze** — a recorded device capture to an aligned training pair.

use super::layout::Content;
use super::{latency, Plan};
use crate::dataset::Quality;
use crate::{align, clip, level, recording};

/// What a device capture measured.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceResult {
    /// The return with the latency removed: one `Vec` per return
    /// channel, each exactly the signal's length, frame `n` the response
    /// to signal frame `n`.
    pub output: Vec<Vec<f32>>,
    /// Frames removed from the recording's start (the start blip's
    /// latency, rounded).
    pub latency_frames: usize,
    /// The start blip's latency to a fraction of a frame.
    pub latency_exact: f64,
    pub quality: Quality,
    /// Frames in clipped runs on the aligned return.
    pub clipped_frames: usize,
    /// The aligned return's peak, dBFS.
    pub peak_dbfs: f64,
}

/// Analyze `recorded` (one `Vec` per return channel, each starting at
/// the frame the signal's first frame went out).
///
/// Fails on a recording too short to hold the signal, a blip that is
/// not found, or start and end blips that disagree by more than
/// `plan.max_drift_frames` (the interface and the device on different
/// clocks: the error gives the drift in ppm).
pub fn analyze(plan: &Plan, recorded: &[Vec<f32>]) -> Result<DeviceResult, String> {
    recording::check(recorded)?;
    let sr = f64::from(plan.sample_rate());
    let mix = mixdown(recorded);
    let start = plan
        .segment("blip_start")
        .ok_or("plan has no blip_start")?
        .start;
    let end = plan
        .segment("blip_end")
        .ok_or("plan has no blip_end")?
        .start;

    let l0 = latency::locate(&mix, sr, start, 0..plan.max_latency_frames as i64)?;
    let window = (sr / 4.0) as i64;
    let centre = l0.round() as i64;
    let l1 = latency::locate(&mix, sr, end, centre - window..centre + window)?;
    let drift_frames = l1 - l0;
    let drift_ppm = drift_frames / (end - start) as f64 * 1e6;
    if drift_frames.abs() > plan.max_drift_frames {
        return Err(format!(
            "clock drift: the end blip arrives {drift_frames:+.2} frames from where the start blip predicts \
             ({drift_ppm:+.1} ppm); the interface and the device are not on one clock (sync them, or resample)"
        ));
    }

    let latency_frames = l0.round().max(0.0) as usize;
    let output = align::shift(recorded, latency_frames, plan.len())?;
    let clipped_frames = clip::clipped_frames(&output);
    let peak = output.iter().map(|c| level::peak(c)).fold(0.0f32, f32::max);
    let quality = Quality {
        noise_floor_dbfs: noise_floor(plan, &output),
        repeat_esr: repeat_esr(plan, &output)?,
        clipped: clipped_frames > 0,
        drift_ppm,
    };
    Ok(DeviceResult {
        output,
        latency_frames,
        latency_exact: l0,
        quality,
        clipped_frames,
        peak_dbfs: level::power_db(f64::from(peak) * f64::from(peak)),
    })
}

fn mixdown(recorded: &[Vec<f32>]) -> Vec<f32> {
    let g = 1.0 / recorded.len() as f32;
    (0..recorded[0].len())
        .map(|t| recorded.iter().map(|c| c[t]).sum::<f32>() * g)
        .collect()
}

/// The median power of the silent segments' second halves (the first
/// half lets the device's tail die away), dBFS.
fn noise_floor(plan: &Plan, output: &[Vec<f32>]) -> f64 {
    let mut powers: Vec<f64> = plan
        .parts()
        .iter()
        .filter(|p| p.content == Content::Silence)
        .map(|p| {
            let r = p.segment.range();
            let half = r.start + r.len() / 2..r.end;
            output
                .iter()
                .map(|c| level::mean_square(&c[half.clone()]))
                .sum::<f64>()
                / output.len() as f64
        })
        .collect();
    powers.sort_by(f64::total_cmp);
    level::power_db(powers[powers.len() / 2])
}

/// The error-to-signal ratio between the two passes of the repeated
/// segment: the noise and nondeterminism floor no model can beat.
fn repeat_esr(plan: &Plan, output: &[Vec<f32>]) -> Result<f64, String> {
    let a = plan
        .segment("repeat_a")
        .ok_or("plan has no repeat_a")?
        .range();
    let b = plan
        .segment("repeat_b")
        .ok_or("plan has no repeat_b")?
        .range();
    let pa: Vec<&[f32]> = output.iter().map(|c| &c[a.clone()]).collect();
    let pb: Vec<&[f32]> = output.iter().map(|c| &c[b.clone()]).collect();
    let esr = level::esr(&pa, &pb);
    if esr.is_finite() {
        Ok(esr)
    } else {
        Err("the first repeat pass is silent but the second is not: the return is unusable".into())
    }
}
