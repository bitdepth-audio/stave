//! Offline pitch shifting: the real-time [`PhaseVocoder`] run over a
//! whole signal, with its latency taken out, so the result lines up with
//! the input sample for sample and keeps its length.

use super::shifter::PhaseVocoder;
use super::vocoder::Reconstruction;
use crate::kernel::node::Stage;
use crate::units::{semitones, Semitones};

/// `input` (at `sample_rate`) with every partial moved by `shift`, the
/// same length and timing: the pitch changes, the tempo does not (a
/// DAW's per-clip transpose).
///
/// This is the [`PhaseVocoder`] (Průša's phase-gradient heap
/// integration with `Reconstruction::Prusa`; identity phase locking with
/// `LarocheDolson`), fed a frame of silence before the signal (so the
/// first sample sits mid-stream, not on the edge of the first analysis
/// window) and its latency of silence after it, and read back from the
/// latency on: output sample `n` is input sample `n` shifted. Formants
/// move with the pitch, as in any phase vocoder.
///
/// `shift` is clamped to ±[`PhaseVocoder::MAX_RANGE`] (four octaves); a
/// zero shift returns the input unchanged. Offline only: it allocates
/// the vocoder and the output.
///
/// Verified by
/// `crates/stave-dsp/src/effects/pitch/tests.rs::offline_shift_lands_on_pitch_and_keeps_length`.
///
/// ```
/// use stave_dsp::effects::pitch::{pitch_shift, Reconstruction};
/// use stave_dsp::units::semitones;
///
/// let x: Vec<f32> = (0..9_600).map(|n| (n as f32 * 0.05).sin()).collect();
/// let y = pitch_shift(&x, 48_000.0, semitones(3.0), Reconstruction::Prusa);
/// assert_eq!(y.len(), x.len());
/// ```
pub fn pitch_shift(
    input: &[f32],
    sample_rate: f32,
    shift: Semitones,
    reconstruction: Reconstruction,
) -> Vec<f32> {
    let st = f64::from(shift.get()).clamp(-PhaseVocoder::MAX_RANGE, PhaseVocoder::MAX_RANGE);
    if st == 0.0 {
        return input.to_vec();
    }
    // The range sets the latency: just wide enough for this shift.
    let range = st.abs().ceil().min(PhaseVocoder::MAX_RANGE);
    let mut pv = PhaseVocoder::new(reconstruction, semitones(range as f32));
    // Shift first: preparing plans the first hop for it.
    pv.set_shift(semitones(st as f32));
    pv.prepare(sample_rate);
    // Input sample `n` goes in at tick `pre + n` and comes out `latency`
    // ticks later.
    let pre = pv.window_samples();
    let skip = pre + pv.latency() as usize;
    let mut out = Vec::with_capacity(input.len());
    for t in 0..skip + input.len() {
        let x = t
            .checked_sub(pre)
            .and_then(|n| input.get(n))
            .copied()
            .unwrap_or(0.0);
        let y = pv.tick(x);
        if t >= skip {
            out.push(y);
        }
    }
    out
}
