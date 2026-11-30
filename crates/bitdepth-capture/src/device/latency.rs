//! **Latency** — where a blip lands in the return.
//!
//! The return around the blip is deconvolved by the blip (the crate's
//! regularised spectral division): the result is the device's
//! band-limited impulse response, and its peak, located to a fraction of
//! a frame, is the latency. For a device with filtering this is where its
//! response peaks, which is the alignment a model wants (the response
//! leads with its strongest part at frame 0).

use core::ops::Range;

use super::blip;
use crate::deconvolve::Inverse;
use crate::peak;

/// The response peak must stand this far above the median of the
/// searched lags, dB, or the blip was not found.
pub const MIN_PROMINENCE_DB: f64 = 20.0;
/// ε for the blip's inverse, re its peak power (−40 dB): the Hann
/// window leaves the chirp's band edges nearly empty, and a weaker ε
/// there would lift the return's noise above the response peak. The
/// peak's position needs a sharp pulse, not an exact spectrum.
pub const REGULARISATION: f64 = 1e-4;

/// The latency, frames, of the blip sent at `sent_at`, searched over
/// `lags` (frames after `sent_at`; may start negative).
pub fn locate(
    mix: &[f32],
    sample_rate: f64,
    sent_at: usize,
    lags: Range<i64>,
) -> Result<f64, String> {
    let chirp = blip::samples(sample_rate);
    let first = (sent_at as i64 + lags.start).max(0);
    let lag0 = first - sent_at as i64;
    let end = ((sent_at as i64 + lags.end) as usize + chirp.len()).min(mix.len());
    if end <= first as usize + chirp.len() {
        return Err(format!(
            "the recording ends before the blip at frame {sent_at} could arrive (record the whole signal)"
        ));
    }
    let region = &mix[first as usize..end];
    let inverse = Inverse::new(
        &chirp,
        region.len(),
        blip::band(sample_rate),
        REGULARISATION,
        sample_rate,
    );
    let d = inverse.apply(region);
    let searched = ((lags.end - lag0) as usize).min(region.len() - chirp.len()) + 1;
    let power: Vec<f64> = d[..searched].iter().map(|v| v * v).collect();
    let (_, at, peak) = peak::locate(&power).ok_or("empty blip search")?;
    let mut sorted = power.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2].max(f64::MIN_POSITIVE);
    let prominence = 10.0 * (peak / median).log10();
    if prominence < MIN_PROMINENCE_DB {
        return Err(format!(
            "blip at frame {sent_at} not found in the return (peak {prominence:.1} dB over the background): \
             check the routing, the send level, and that the return is this signal"
        ));
    }
    Ok(lag0 as f64 + at)
}
