//! Nulling a host's bounce against the reference: align by the reported
//! latency (a host that compensates it starts its bounce that many frames
//! earlier) with a search of a block either side for the host's own
//! offset, subtract, and measure what is left.

use serde::Serialize;

use super::case::{Budget, Case};

/// Floor for a level of exact silence, dB.
const SILENT_DB: f64 = -200.0;

/// What a comparison found.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Diff {
    pub pass: bool,
    /// Why it failed (empty when it passed).
    pub reasons: Vec<String>,
    pub budget: Budget,
    pub latency: u32,
    /// The bounce's frame `i` lines up with the reference's `i + offset`.
    pub offset: i64,
    pub frames_compared: u64,
    pub residual_peak_dbfs: f64,
    pub residual_rms_dbfs: f64,
    pub reference_rms_dbfs: f64,
    /// The residual's RMS against the reference's, dB.
    pub residual_db: f64,
    /// The channel and the bounce frame of the residual's peak.
    pub peak_channel: usize,
    pub peak_frame: u64,
    pub warnings: Vec<String>,
}

pub fn db(amplitude: f64) -> f64 {
    if amplitude > 0.0 {
        (20.0 * amplitude.log10()).max(SILENT_DB)
    } else {
        SILENT_DB
    }
}

/// The overlap of the bounce from `offset`: (first bounce frame, frames).
fn span(reference: usize, bounce: usize, offset: i64) -> (usize, usize) {
    let start = (-offset).max(0) as usize;
    let end = bounce.min((reference as i64 - offset).max(0) as usize);
    (start, end.saturating_sub(start))
}

/// The residual energy at `offset`, per frame compared.
fn energy(reference: &[Vec<f32>], bounce: &[Vec<f32>], offset: i64) -> f64 {
    let (start, n) = span(reference[0].len(), bounce[0].len(), offset);
    if n == 0 {
        return f64::INFINITY;
    }
    let mut sum = 0.0;
    for (r, b) in reference.iter().zip(bounce) {
        let r = &r[(start as i64 + offset) as usize..][..n];
        for (x, y) in r.iter().zip(&b[start..start + n]) {
            let d = f64::from(*y) - f64::from(*x);
            sum += d * d;
        }
    }
    sum / n as f64
}

/// The offset in `latency ± block` with the least residual, the one
/// nearest the latency on a tie.
pub fn align(reference: &[Vec<f32>], bounce: &[Vec<f32>], latency: u32, block: usize) -> i64 {
    let (l, b) = (i64::from(latency), block as i64);
    let mut best = (f64::INFINITY, l);
    for d in 0..=b {
        for offset in [l - d, l + d] {
            let e = energy(reference, bounce, offset);
            if e < best.0 {
                best = (e, offset);
            }
        }
    }
    best.1
}

/// Compare a bounce with the reference under the case's budget. Both are
/// planar channels at `rate` (the caller checks the WAVs' rates).
pub fn compare(case: &Case, reference: &[Vec<f32>], bounce: &[Vec<f32>]) -> Diff {
    let mut diff = Diff {
        pass: false,
        reasons: Vec::new(),
        budget: case.budget,
        latency: case.latency,
        offset: i64::from(case.latency),
        frames_compared: 0,
        residual_peak_dbfs: SILENT_DB,
        residual_rms_dbfs: SILENT_DB,
        reference_rms_dbfs: SILENT_DB,
        residual_db: 0.0,
        peak_channel: 0,
        peak_frame: 0,
        warnings: Vec::new(),
    };
    if reference.is_empty() || reference.len() != bounce.len() {
        diff.reasons.push(format!(
            "the bounce has {} channels, the reference {}",
            bounce.len(),
            reference.len()
        ));
        return diff;
    }
    let non_finite = |w: &[Vec<f32>]| w.iter().flatten().filter(|s| !s.is_finite()).count();
    let (in_reference, in_bounce) = (non_finite(reference), non_finite(bounce));
    if in_reference > 0 {
        diff.reasons.push(format!(
            "the reference has {in_reference} NaN or infinite samples: the plugin makes them in stave-host too"
        ));
    }
    if in_bounce > 0 {
        diff.reasons.push(format!(
            "the bounce has {in_bounce} NaN or infinite samples"
        ));
    }
    if in_reference + in_bounce > 0 {
        return diff;
    }
    let needed = case.stimulus_frames() as usize;
    if bounce[0].len() < needed {
        diff.reasons.push(format!(
            "the bounce is {} frames, shorter than the stimulus's {needed}",
            bounce[0].len()
        ));
        return diff;
    }
    diff.offset = align(reference, bounce, case.latency, case.block);
    let (start, n) = span(reference[0].len(), bounce[0].len(), diff.offset);
    diff.frames_compared = n as u64;
    let (mut res, mut sig, mut peak) = (0.0f64, 0.0f64, 0.0f64);
    for (c, (r, b)) in reference.iter().zip(bounce).enumerate() {
        let r = &r[(start as i64 + diff.offset) as usize..][..n];
        for (i, (x, y)) in r.iter().zip(&b[start..start + n]).enumerate() {
            let d = f64::from(*y) - f64::from(*x);
            res += d * d;
            sig += f64::from(*x) * f64::from(*x);
            if d.abs() > peak {
                peak = d.abs();
                diff.peak_channel = c;
                diff.peak_frame = (start + i) as u64;
            }
        }
    }
    let count = (n * reference.len()).max(1) as f64;
    diff.residual_peak_dbfs = db(peak);
    diff.residual_rms_dbfs = db((res / count).sqrt());
    diff.reference_rms_dbfs = db((sig / count).sqrt());
    diff.residual_db = diff.residual_rms_dbfs - diff.reference_rms_dbfs;
    if diff.reference_rms_dbfs < -120.0 {
        diff.warnings
            .push("the reference is silent: the case drives nothing to compare".into());
    }
    if diff.offset != i64::from(case.latency) {
        diff.warnings.push(format!(
            "aligned at {} frames, not the reported latency {}",
            diff.offset, case.latency
        ));
    }
    match case.budget {
        Budget::Strict { peak_dbfs } if diff.residual_peak_dbfs > peak_dbfs => {
            diff.reasons.push(format!(
                "residual peak {:.1} dBFS is over the {peak_dbfs} dBFS budget",
                diff.residual_peak_dbfs
            ));
        }
        Budget::Relative { residual_db } if diff.residual_db > residual_db => {
            diff.reasons.push(format!(
                "residual {:.1} dB under the reference is over the {residual_db} dB budget",
                diff.residual_db
            ));
        }
        _ => {}
    }
    diff.pass = diff.reasons.is_empty();
    diff
}

/// `seconds` of the residual's peak channel around its peak (mono), as
/// evidence a person can listen to.
pub fn excerpt(
    reference: &[Vec<f32>],
    bounce: &[Vec<f32>],
    diff: &Diff,
    frames: usize,
) -> Vec<f32> {
    let (start, n) = span(reference[0].len(), bounce[0].len(), diff.offset);
    let (r, b) = (&reference[diff.peak_channel], &bounce[diff.peak_channel]);
    let peak = diff.peak_frame as usize;
    let first = peak.saturating_sub(frames / 2).max(start);
    let last = (first + frames).min(start + n);
    (first..last)
        .map(|i| b[i] - r[(i as i64 + diff.offset) as usize])
        .collect()
}
