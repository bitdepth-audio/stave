//! The smear: what the device plays when the graph's block is not ready
//! in time — a windowed continuation of the last good audio, never zeros
//! and never a step.
//!
//! Every frame the device gets passes through here ([`Smear::pass`] for
//! the graph's own audio, [`Smear::fill`] for a continuation), so the
//! smear always knows the last [`HISTORY`] frames that were heard.
//!
//! - **Entering** a smear freezes the last [`GRAIN`] frames heard as a
//!   grain and loops it, fading (a half-life of [`HALF_LIFE_S`]) so a long
//!   overload sinks to silence instead of buzzing: the Chase Bliss Mood's
//!   smear, not a CD skip.
//! - **Every jump** (into the grain, round its loop, back to the graph's
//!   audio) is joined by an offset ramp: the gap between the last sample
//!   heard and the new source's own predecessor is added to the new
//!   source and faded out over [`FIX`] frames on a raised cosine. The
//!   join is continuous in value, the correction's slope starts at zero,
//!   and the new source keeps its own waveform.
//! - **Resuming**: the song waits while the smear plays (the engine does
//!   not advance the transport over it), so the graph's next sample
//!   follows the last one it made; the ramp joins it from wherever the
//!   smear was.
//!
//! Real-time: everything is allocated in [`Smear::new`]; `pass` and
//! `fill` only read and write those buffers. The first [`CHANNELS`]
//! output channels are tracked; others pass untouched and are silent
//! while smearing.

/// Output channels the smear follows.
pub const CHANNELS: usize = 16;
/// Frames of history kept per channel (a power of two).
pub const HISTORY: usize = 4096;
/// Longest grain, frames (about 43 ms at 48 kHz).
pub const GRAIN: usize = 2048;
/// Shortest history worth looping; with less the smear fades the last
/// sample to silence.
const MIN_GRAIN: usize = 64;
/// Frames each join's correction takes to fade out (about 5 ms at 48 kHz).
pub const FIX: usize = 256;
/// The smear's gain halves this often while it lasts, seconds.
pub const HALF_LIFE_S: f64 = 0.35;

/// See the module docs.
pub struct Smear {
    /// `CHANNELS` × `HISTORY`, channel-major ring.
    hist: Box<[f32]>,
    /// Frames ever recorded into `hist`.
    written: u64,
    /// `CHANNELS` × `GRAIN`: the frozen grain while smearing.
    grain: Box<[f32]>,
    grain_len: usize,
    /// The sample before the grain's first, per channel.
    grain_pred: [f32; CHANNELS],
    /// The graph's last sample before this smear, per channel.
    real_pred: [f32; CHANNELS],
    /// The graph's last sample, uncorrected.
    last_real: [f32; CHANNELS],
    /// The last sample played.
    last: [f32; CHANNELS],
    /// The correction being faded out, per channel.
    delta: [f32; CHANNELS],
    /// Frames into the correction's ramp (`FIX`: finished).
    fix_t: usize,
    /// The raised-cosine ramp, 1 → 0 over `FIX` frames.
    ramp: Box<[f32]>,
    /// Playing a continuation.
    active: bool,
    /// Read position in the grain.
    pos: usize,
    gain: f32,
    /// Per-frame gain multiplier.
    decay: f32,
}

impl Smear {
    /// A smear for a device at `sample_rate`. Allocates.
    pub fn new(sample_rate: f64) -> Self {
        let ramp = (0..FIX)
            .map(|t| (0.5 * (1.0 + (std::f64::consts::PI * t as f64 / FIX as f64).cos())) as f32)
            .collect();
        Self {
            hist: vec![0.0; CHANNELS * HISTORY].into_boxed_slice(),
            written: 0,
            grain: vec![0.0; CHANNELS * GRAIN].into_boxed_slice(),
            grain_len: 0,
            grain_pred: [0.0; CHANNELS],
            real_pred: [0.0; CHANNELS],
            last_real: [0.0; CHANNELS],
            last: [0.0; CHANNELS],
            delta: [0.0; CHANNELS],
            fix_t: FIX,
            ramp,
            active: false,
            pos: 0,
            gain: 1.0,
            decay: Self::decay_for(sample_rate),
        }
    }

    fn decay_for(sample_rate: f64) -> f32 {
        0.5f64.powf(1.0 / (HALF_LIFE_S * sample_rate.max(1.0))) as f32
    }

    /// Forget everything heard (a new device or rate). No allocation.
    pub fn reset(&mut self, sample_rate: f64) {
        self.written = 0;
        self.grain_len = 0;
        self.last = [0.0; CHANNELS];
        self.last_real = [0.0; CHANNELS];
        self.delta = [0.0; CHANNELS];
        self.fix_t = FIX;
        self.active = false;
        self.decay = Self::decay_for(sample_rate);
    }

    /// Whether the last frames played were a continuation.
    pub fn is_smearing(&self) -> bool {
        self.active
    }

    #[inline]
    fn record(&mut self, c: usize, v: f32) {
        let at = c * HISTORY + (self.written as usize & (HISTORY - 1));
        self.hist[at] = v;
    }

    #[inline]
    fn correction(&self, c: usize) -> f32 {
        if self.fix_t < FIX {
            self.delta[c] * self.ramp[self.fix_t]
        } else {
            0.0
        }
    }

    /// `outs[c][from..from + n]` holds the graph's audio: join it to what
    /// was played before (ending a smear if one was playing) and remember it.
    pub fn pass(&mut self, outs: &mut [&mut [f32]], from: usize, n: usize) {
        let ch = outs.len().min(CHANNELS);
        if self.active {
            self.active = false;
            for c in 0..CHANNELS {
                self.delta[c] = self.last[c] - self.real_pred[c];
            }
            self.fix_t = 0;
        }
        for i in 0..n {
            for c in 0..ch {
                let Some(out) = outs[c].get_mut(from + i) else {
                    continue;
                };
                let raw = *out;
                let v = raw + self.correction(c);
                *out = v;
                self.last_real[c] = raw;
                self.last[c] = v;
                self.record(c, v);
            }
            for c in ch..CHANNELS {
                self.last[c] = 0.0;
                self.last_real[c] = 0.0;
                self.record(c, 0.0);
            }
            self.written += 1;
            self.fix_t = (self.fix_t + 1).min(FIX);
        }
    }

    /// Freeze the grain: the last frames heard.
    fn enter(&mut self) {
        let heard = self.written.min(HISTORY as u64) as usize;
        let len = heard.saturating_sub(1).min(GRAIN);
        self.grain_len = if len >= MIN_GRAIN { len } else { 0 };
        let start = self.written - self.grain_len as u64;
        for c in 0..CHANNELS {
            let h = &self.hist[c * HISTORY..(c + 1) * HISTORY];
            let at = |f: u64| h[f as usize & (HISTORY - 1)];
            for i in 0..self.grain_len {
                self.grain[c * GRAIN + i] = at(start + i as u64);
            }
            self.grain_pred[c] = if self.grain_len > 0 {
                at(start - 1)
            } else {
                0.0
            };
            self.real_pred[c] = self.last_real[c];
            // The grain's first sample follows its predecessor; the gap
            // from what was last heard is ramped out.
            self.delta[c] = self.last[c] - self.grain_pred[c];
        }
        self.pos = 0;
        self.gain = 1.0;
        self.fix_t = 0;
        self.active = true;
    }

    /// Write a continuation into `outs[c][from..from + n]` (starting a
    /// smear if none is playing).
    pub fn fill(&mut self, outs: &mut [&mut [f32]], from: usize, n: usize) {
        if !self.active {
            self.enter();
        }
        let ch = outs.len().min(CHANNELS);
        for i in 0..n {
            if self.grain_len > 0 && self.pos == self.grain_len {
                // Round the loop: the grain's start follows its predecessor.
                self.pos = 0;
                for c in 0..CHANNELS {
                    self.delta[c] = self.last[c] - self.gain * self.grain_pred[c];
                }
                self.fix_t = 0;
            }
            for c in 0..CHANNELS {
                let src = if self.grain_len > 0 {
                    self.gain * self.grain[c * GRAIN + self.pos]
                } else {
                    0.0
                };
                let v = src + self.correction(c);
                self.last[c] = v;
                self.record(c, v);
                if c < ch {
                    if let Some(out) = outs[c].get_mut(from + i) {
                        *out = v;
                    }
                }
            }
            for out in outs.iter_mut().skip(ch) {
                if let Some(o) = out.get_mut(from + i) {
                    *o = 0.0;
                }
            }
            self.written += 1;
            self.pos += 1;
            self.fix_t = (self.fix_t + 1).min(FIX);
            self.gain *= self.decay;
        }
    }
}

/// The largest step between neighbouring samples of `x` (a click is a
/// step far above what the signal's own content makes).
pub fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;
    const HZ: f64 = 220.0;
    const AMP: f32 = 0.8;

    /// A stateful sine, as a graph would make it.
    struct Sine(f64);
    impl Sine {
        fn next(&mut self, n: usize) -> Vec<f32> {
            (0..n)
                .map(|_| {
                    let v = AMP * (self.0 * std::f64::consts::TAU).sin() as f32;
                    self.0 = (self.0 + HZ / RATE).fract();
                    v
                })
                .collect()
        }
    }

    /// The steepest step a clean sine makes.
    fn clean_step() -> f32 {
        AMP * (std::f64::consts::TAU * HZ / RATE) as f32
    }

    /// Play `plan` (true: the graph's next block, false: a smeared
    /// block) of `block`-frame blocks in stereo; the left channel heard.
    fn play(plan: &[bool], block: usize) -> Vec<f32> {
        let mut s = Smear::new(RATE);
        let mut sine = Sine(0.0);
        let mut heard = Vec::new();
        for &real in plan {
            let mut l = vec![0.0f32; block];
            let mut r = vec![0.0f32; block];
            if real {
                l = sine.next(block);
                r.copy_from_slice(&l);
                s.pass(&mut [&mut l[..], &mut r[..]], 0, block);
            } else {
                s.fill(&mut [&mut l[..], &mut r[..]], 0, block);
            }
            heard.extend_from_slice(&l);
        }
        heard
    }

    #[test]
    fn audio_that_never_smears_passes_untouched() {
        let mut sine = Sine(0.0);
        let mut s = Smear::new(RATE);
        for _ in 0..50 {
            let a = sine.next(128);
            let mut l = a.clone();
            s.pass(&mut [&mut l[..]], 0, 128);
            assert_eq!(l, a);
        }
    }

    #[test]
    fn a_missed_block_and_the_way_back_never_step() {
        // Rendered, then one, three and twenty missed blocks between
        // rendered ones: each entry, loop and exit is joined.
        let mut plan = vec![true; 40];
        for gap in [1, 3, 20] {
            plan.extend(std::iter::repeat_n(false, gap));
            plan.extend(std::iter::repeat_n(true, 10));
        }
        let heard = play(&plan, 128);
        let step = max_step(&heard);
        assert!(
            step < 2.0 * clean_step(),
            "largest step {step} vs the sine's own {}",
            clean_step()
        );
        assert!(heard.iter().all(|x| x.is_finite()));
        // Never a dropout: no run of 64 zeros once sound started.
        let zero_run = heard[128..]
            .split(|x| x.abs() > 1e-4)
            .map(<[f32]>::len)
            .max()
            .unwrap_or(0);
        assert!(zero_run < 64, "a run of {zero_run} near-zero samples");
    }

    #[test]
    fn a_long_smear_sinks_to_silence_smoothly() {
        let mut plan = vec![true; 40];
        plan.extend(std::iter::repeat_n(false, (3.0 * RATE / 128.0) as usize));
        let heard = play(&plan, 128);
        let tail = &heard[heard.len() - 4800..];
        let peak = tail.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak < AMP * 0.01, "still {peak} after three seconds");
        assert!(max_step(&heard) < 2.0 * clean_step());
    }

    #[test]
    fn a_smear_with_nothing_heard_fades_the_last_sample_out() {
        let mut s = Smear::new(RATE);
        let mut l = [0.5f32; 8];
        s.pass(&mut [&mut l[..]], 0, 8);
        let mut out = vec![9.0f32; 1024];
        s.fill(&mut [&mut out[..]], 0, 1024);
        assert!(
            (out[0] - 0.5).abs() < 1e-3,
            "starts where it was: {}",
            out[0]
        );
        assert!(out[FIX..].iter().all(|x| x.abs() < 1e-6));
        // The fade of a 0.5 step over FIX frames on a raised cosine.
        assert!(max_step(&out) < 0.5 * std::f32::consts::PI / FIX as f32 * 0.51 + 1e-6);
    }

    #[test]
    fn channels_past_the_tracked_ones_are_silent_while_smearing() {
        let mut s = Smear::new(RATE);
        let mut bufs: Vec<Vec<f32>> = (0..CHANNELS + 2).map(|_| vec![0.25; 256]).collect();
        let mut outs: Vec<&mut [f32]> = bufs.iter_mut().map(|b| &mut b[..]).collect();
        s.pass(&mut outs, 0, 256);
        s.fill(&mut outs, 0, 256);
        assert!(outs[CHANNELS].iter().all(|&x| x == 0.0));
        assert!(
            outs[0].iter().all(|x| x.abs() > 0.2),
            "the grain of a constant is that constant"
        );
    }

    #[test]
    fn a_short_device_bus_is_not_written_past() {
        let mut s = Smear::new(RATE);
        let mut l = vec![0.1f32; 64];
        let mut empty: [f32; 0] = [];
        s.pass(&mut [&mut l[..], &mut empty[..]], 0, 64);
        s.fill(&mut [&mut l[..], &mut empty[..]], 0, 64);
    }
}
