//! The look-ahead brickwall limiter, on sample peaks or true peaks.

use crate::kernel::denormal;
use crate::kernel::node::{Stage, Tail};
use crate::kernel::sinc;
use crate::primitives::filters::one_pole::tau_coeff;
use crate::primitives::gain::db_to_amp;
use crate::primitives::time::delay::DelayLine;
use crate::units::Db;
use crate::units::Seconds;

/// Interpolator taps on each side of a reconstructed point — the
/// BS.1770-4 annex 2 meter's (and `stave_measure::loudness::TruePeak`'s
/// default).
const HALF_TAPS: usize = 16;
/// Points per sample interval the true-peak detector reconstructs.
const OVERSAMPLING: usize = 4;
/// The input history the interpolator reads (a power of two above
/// `2·HALF_TAPS`).
const HISTORY: usize = 64;
/// The interpolator: kernel `p` is the one of fraction
/// `(p + 1)/OVERSAMPLING`, `2·HALF_TAPS` taps.
type Kernels = [[f32; 2 * HALF_TAPS]; OVERSAMPLING - 1];
/// The shortest ramp (samples) in true-peak mode: twice the
/// interpolator's support. The gain then changes little across any one
/// reconstructed point's 32 taps, which is what keeps the reconstructed
/// output under the ceiling; shorter ramps measured up to +0.016 dB over
/// it on a clipped square (`tests::the_limiter_never_exceeds_its_ceiling`,
/// which first holds at 48 samples).
const MIN_TRUE_PEAK_RAMP: usize = 4 * HALF_TAPS;
/// The gain is scaled by this so the running mean's rounding (a few
/// ulps over the lookahead) can never lift it over the ceiling:
/// −0.00001 dB.
const ROUNDING_GUARD: f32 = 1.0 - 1e-6;

/// What a [`Limiter`] holds under its ceiling.
///
/// # Models
/// Sample peaks (the stored values) or true peaks (the reconstructed
/// waveform between them, ITU-R BS.1770-4 annex 2).
///
/// # Derivation
/// See [`Limiter`].
///
/// # Verified
/// `crates/stave-dsp/src/effects/dynamics/tests.rs::the_limiter_never_exceeds_its_ceiling`.
///
/// # Cost
/// None (data); true peak costs the interpolator (datasheet).
///
/// # Aliasing
/// None.
///
/// # Valid ranges
/// Either.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Peaks {
    /// The samples themselves.
    Sample,
    /// The 4× reconstructed waveform (inter-sample peaks).
    #[default]
    True,
}

/// A look-ahead brickwall limiter: the output never exceeds the
/// ceiling, sample or true peak, and the gain moves smoothly into each
/// peak instead of clipping it.
///
/// # Models
/// The standard look-ahead peak limiter (Zölzer, *DAFX* 2nd ed. §4.2.2;
/// the min-hold / moving-average gain of Giannoulis et al. 2012 §5),
/// detecting true peak with the BS.1770-4 interpolator. Algorithmic; no
/// hardware claim.
///
/// # Derivation
/// For each sample the required gain is `min(1, ceiling/p)`, `p` the
/// peak of the sample and the reconstructed points of the intervals on
/// either side (4×, 32-tap Blackman-windowed sinc, as the meter). A
/// running minimum over `L + 2H` samples (`L` the lookahead, `H` the
/// interpolator's half length, 0 for sample peaks) holds it; a one-pole
/// release lets it recover; a moving average over `L` samples ramps
/// into it. Every sample within `H` of a peak is then scaled by at most
/// that peak's gain, and the audio is delayed by `H + (L − 1) + H` so
/// the ramp finishes as the peak arrives. [`latency`](Stage::latency)
/// reports that delay exactly.
///
/// # Verified
/// `crates/stave-dsp/src/effects/dynamics/tests.rs::the_limiter_never_exceeds_its_ceiling`: on hostile signals (a +12 dB sine at
/// `sample_rate/4` and 45°, all inter-sample overs; +20 dB noise; noise
/// bursts, a near-Nyquist sweep, a clipped square, spikes, a DC step;
/// lookaheads 0.1–5 ms) the output's true peak, measured by
/// `stave_measure::loudness::TruePeak`, never exceeds the ceiling (worst
/// −0.000004 dB); sample-peak mode never exceeds it in samples; an impulse
/// under the ceiling arrives at exactly `latency` samples; the release
/// time constant measures the setting within 2 %.
///
/// # Cost
/// `"Limiter (true peak)"` and `"Limiter (sample peak)"` on the datasheet.
///
/// # Aliasing
/// The gain is band-limited by the ramp (an `L`-sample moving average);
/// the limiter adds no oversampling of its own.
///
/// # Valid ranges
/// Ceiling `≤ 0` dB(TP) in practice (any finite value works); lookahead
/// `≥ 0` ms, at least one sample, and in true-peak mode at least 64
/// samples (1.33 ms at 48 kHz; see `MIN_TRUE_PEAK_RAMP`); release
/// `≥ 0` ms.
#[derive(Clone, Debug)]
pub struct Limiter {
    peaks: Peaks,
    ceiling_db: f32,
    lookahead_ms: f32,
    release_ms: f32,
    sample_rate: f32,
    ceiling: f32,
    release: f32,
    lookahead: usize,
    hold: usize,
    kernels: Kernels,
    /// The last `HISTORY` inputs, each held twice, `HISTORY` apart: any
    /// run of taps that starts in the first half is contiguous.
    history: [f32; 2 * HISTORY],
    frame: usize,
    previous_interval: f32,
    minimum: MinWindow,
    recovered: f32,
    ramp: Vec<f32>,
    ramp_position: usize,
    ramp_sum: f64,
    audio: DelayLine,
}

impl Limiter {
    /// A limiter on `peaks` at `ceiling_db`, with 1.5 ms lookahead and
    /// 50 ms release. Buffers are allocated in `prepare`.
    pub fn new(peaks: Peaks, ceiling: Db) -> Self {
        let ceiling_db = ceiling.get();
        let mut l = Self {
            peaks,
            ceiling_db,
            lookahead_ms: 1.5,
            release_ms: 50.0,
            sample_rate: 48_000.0,
            ceiling: 1.0,
            release: 1.0,
            lookahead: 1,
            hold: 0,
            kernels: true_peak_kernels(),
            history: [0.0; 2 * HISTORY],
            frame: 0,
            previous_interval: 0.0,
            minimum: MinWindow::default(),
            recovered: 1.0,
            ramp: Vec::new(),
            ramp_position: 0,
            ramp_sum: 0.0,
            audio: DelayLine::new(),
        };
        l.update();
        l
    }

    /// The ceiling in dB (true peak or sample peak, per [`Peaks`]).
    pub fn set_ceiling(&mut self, ceiling: Db) {
        let db = ceiling.get();
        self.ceiling_db = db;
        self.update();
    }

    /// The release time constant (gain recovery, 63 %).
    pub fn set_release(&mut self, release: Seconds) {
        let ms = release.to_ms() as f32;
        self.release_ms = ms;
        self.update();
    }

    /// The lookahead: how long the gain ramps into a peak. Changes the
    /// latency, so it takes effect at the next `prepare`.
    pub fn set_lookahead(&mut self, lookahead: Seconds) {
        let ms = lookahead.to_ms() as f32;
        self.lookahead_ms = ms.max(0.0);
    }

    /// The gain applied to the sample now leaving (linear, ≤ 1), for a
    /// meter.
    pub fn gain(&self) -> f32 {
        (self.ramp_sum / self.lookahead as f64) as f32
    }

    fn update(&mut self) {
        self.ceiling = db_to_amp(self.ceiling_db);
        self.release = tau_coeff(
            Seconds::new(f64::from(self.release_ms / 1000.0)),
            self.sample_rate,
        );
    }

    /// Samples between the detector's newest input and the sample it
    /// judges (the interpolator's look forward).
    fn detector_delay(&self) -> usize {
        match self.peaks {
            Peaks::Sample => 0,
            Peaks::True => HALF_TAPS,
        }
    }

    /// Take `x` as the newest input.
    #[inline]
    fn remember(&mut self, x: f32) {
        self.frame = (self.frame + 1) % HISTORY;
        self.history[self.frame] = x;
        self.history[self.frame + HISTORY] = x;
    }

    /// The largest magnitude of the reconstructed points strictly
    /// between the sample `HALF_TAPS` back and the one after it.
    ///
    /// Each point is [`stave_simd::dot4`] of its kernel and the window:
    /// the sum in four partial sums (tap `k` in partial `k mod 4`), added
    /// pairwise, one vector register on every target. One sum in tap
    /// order was a chain of `2·HALF_TAPS` adds a sample, and the
    /// detector's whole cost was that chain's latency; four partials are
    /// four chains a quarter as long, side by side, and the three points'
    /// chains run beside each other. The order of the adds changes the
    /// rounding: against the sum in tap order a point moves by at most a
    /// few parts in 10⁷ of the largest input in its window
    /// (`tests::the_detector_is_the_in_order_sum_within_rounding` holds
    /// 2e-6; the limiter's output moved by at most −124 dB of the
    /// signal); the order itself is fixed, the same on every target
    /// (`tests::the_detector_is_four_partial_sums_to_the_bit`).
    /// `stave_measure`'s true-peak meter sums for itself, in order: a
    /// measurement stays exact.
    #[inline]
    fn interval_peak(&self) -> f32 {
        // taps cover history[frame − 2·HALF + 1 ..= frame], one run in
        // the mirrored ring.
        let at = (self.frame + HISTORY - (2 * HALF_TAPS - 1)) % HISTORY;
        let window = &self.history[at..at + 2 * HALF_TAPS];
        self.kernels.iter().fold(0.0f32, |peak, kernel| {
            peak.max(stave_simd::dot4(window, kernel).abs())
        })
    }
}

/// The BS.1770-4 interpolator ([`sinc::true_peak`], the kernel
/// `stave_measure`'s true-peak meter reads with) for each of the
/// `OVERSAMPLING − 1` fractions, `2·HALF_TAPS` taps apiece.
fn true_peak_kernels() -> Kernels {
    let mut kernels = [[0.0f32; 2 * HALF_TAPS]; OVERSAMPLING - 1];
    for (p, kernel) in kernels.iter_mut().enumerate() {
        let mut taps = [0.0f64; 2 * HALF_TAPS];
        sinc::true_peak(&mut taps, (p + 1) as f64 / OVERSAMPLING as f64);
        *kernel = taps.map(|tap| tap as f32);
    }
    kernels
}

impl Stage for Limiter {
    fn prepare(&mut self, sample_rate: f32) {
        debug_assert!(sample_rate > 0.0, "sample rate must be positive");
        self.sample_rate = sample_rate;
        self.update();
        self.lookahead = ((self.lookahead_ms * sample_rate / 1000.0).round() as usize).max(1);
        if self.peaks == Peaks::True {
            self.lookahead = self.lookahead.max(MIN_TRUE_PEAK_RAMP);
        }
        self.hold = self.detector_delay();
        self.minimum.allocate(self.lookahead + 2 * self.hold);
        self.ramp = vec![1.0; self.lookahead];
        self.audio.allocate(self.latency() as usize + 1);
        self.reset();
    }

    fn reset(&mut self) {
        self.history = [0.0; 2 * HISTORY];
        self.frame = 0;
        self.previous_interval = 0.0;
        self.minimum.reset();
        self.recovered = 1.0;
        self.ramp.fill(1.0);
        self.ramp_position = 0;
        self.ramp_sum = self.ramp.len() as f64;
        self.audio.reset();
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let x = denormal::finite_or_zero(x);
        // Detect: the peak around the sample `detector_delay` back.
        let peak = match self.peaks {
            Peaks::Sample => x.abs(),
            Peaks::True => {
                self.remember(x);
                let judged = self.history[(self.frame + HISTORY - HALF_TAPS) % HISTORY];
                let next = self.interval_peak();
                let peak = judged.abs().max(next).max(self.previous_interval);
                self.previous_interval = next;
                peak
            }
        };
        let required = if peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        // Hold, recover, ramp.
        let held = self.minimum.push(required);
        self.recovered = if held < self.recovered {
            held
        } else {
            self.recovered + (held - self.recovered) * self.release
        };
        if let Some(slot) = self.ramp.get_mut(self.ramp_position) {
            self.ramp_sum += f64::from(self.recovered) - f64::from(*slot);
            *slot = self.recovered;
            self.ramp_position += 1;
            if self.ramp_position == self.ramp.len() {
                self.ramp_position = 0;
            }
        }
        let gain = (self.ramp_sum / self.lookahead as f64) as f32 * ROUNDING_GUARD;
        // The audio, delayed so the ramp completes as its peak arrives.
        self.audio.write(x);
        let delayed = self.audio.read_int(self.latency() as usize);
        self.audio.advance();
        delayed * gain.min(1.0)
    }

    /// Detector delay + ramp + hold: `H + (L − 1) + H` samples.
    fn latency(&self) -> u32 {
        (self.detector_delay() + self.lookahead - 1 + self.hold) as u32
    }

    /// The delayed audio drains after the input stops.
    fn tail(&self) -> Tail {
        Tail::samples(self.latency())
    }
}

/// A running minimum over the last `window` values: a monotonic deque
/// in a fixed ring (allocated once), amortised O(1) per push.
#[derive(Clone, Debug, Default)]
struct MinWindow {
    values: Vec<(u64, f32)>,
    head: usize,
    len: usize,
    window: u64,
    count: u64,
}

impl MinWindow {
    fn allocate(&mut self, window: usize) {
        self.values = vec![(0, 1.0); window.max(1) + 1];
        self.window = window.max(1) as u64;
        self.reset();
    }

    fn reset(&mut self) {
        self.head = 0;
        self.len = 0;
        self.count = 0;
    }

    /// Push `value`; the minimum of the last `window` values.
    #[inline]
    fn push(&mut self, value: f32) -> f32 {
        let cap = self.values.len();
        if cap == 0 {
            return value;
        }
        // An index under twice the capacity, wrapped into the ring (a
        // compare, where a remainder by the capacity divides).
        let wrap = |i: usize| if i >= cap { i - cap } else { i };
        // Drop larger-or-equal values from the back: they can never be
        // the minimum again.
        while self.len > 0 {
            let back = wrap(self.head + self.len - 1);
            if self.values[back].1 >= value {
                self.len -= 1;
            } else {
                break;
            }
        }
        // Expire the front.
        while self.len > 0 && self.values[self.head].0 + self.window <= self.count {
            self.head = wrap(self.head + 1);
            self.len -= 1;
        }
        let slot = wrap(self.head + self.len);
        self.values[slot] = (self.count, value);
        self.len += 1;
        self.count += 1;
        self.values[self.head].1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: u32) -> impl FnMut() -> f32 {
        let mut state = seed;
        move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        }
    }

    /// The detector adds each point in four partial sums. Against the
    /// same kernel's sum in tap order it moves only by rounding: within
    /// 2e-6 of the largest input in the window (measured worst 4.8e-7),
    /// from full scale down to denormal-sized inputs.
    #[test]
    fn the_detector_is_the_in_order_sum_within_rounding() {
        const LIMIT: f64 = 2e-6;
        let mut limiter = Limiter::new(Peaks::True, Db::new(-1.0));
        limiter.prepare(48_000.0);
        let mut noise = lcg(3);
        let mut worst = 0.0f64;
        for n in 0..400 * HISTORY {
            let scale = [4.0, 1.0, 1e-3, 1e-38][(n / (100 * HISTORY)) % 4];
            // Noise, with runs of one sign (the sums' worst case is all
            // products adding).
            let x = if (n / 97) % 3 == 0 {
                noise().abs()
            } else {
                noise()
            };
            limiter.remember(scale * x);
            let mut peak = 0.0f32;
            for p in 0..OVERSAMPLING - 1 {
                let mut taps = [0.0f64; 2 * HALF_TAPS];
                sinc::true_peak(&mut taps, (p + 1) as f64 / OVERSAMPLING as f64);
                let mut y = 0.0f32;
                for (k, tap) in taps.iter().enumerate() {
                    let at = limiter.frame + HISTORY - (2 * HALF_TAPS - 1) + k;
                    y += *tap as f32 * limiter.history[at % HISTORY];
                }
                peak = peak.max(y.abs());
            }
            let largest = limiter.history[..HISTORY]
                .iter()
                .fold(0.0f32, |m, v| m.max(v.abs()));
            let off = f64::from((limiter.interval_peak() - peak).abs());
            if largest > 0.0 {
                worst = worst.max(off / f64::from(largest));
            }
            assert!(
                off <= LIMIT * f64::from(largest),
                "sample {n}: {off:e} of {largest:e}"
            );
        }
        println!("detector: worst {worst:.3e} of the window's largest input");
    }

    /// The detector is its stated order to the bit, however the target
    /// packs it into vectors: each point's taps `k` in partial
    /// `k mod 4`, each partial in tap order, the four added pairwise.
    #[test]
    fn the_detector_is_four_partial_sums_to_the_bit() {
        let mut limiter = Limiter::new(Peaks::True, Db::new(-1.0));
        limiter.prepare(48_000.0);
        let mut noise = lcg(5);
        for n in 0..8 * HISTORY {
            let scale = [4.0, 1.0, 1e-3, 1e-38][(n / (2 * HISTORY)) % 4];
            limiter.remember(scale * noise());
            let mut peak = 0.0f32;
            for p in 0..OVERSAMPLING - 1 {
                let mut taps = [0.0f64; 2 * HALF_TAPS];
                sinc::true_peak(&mut taps, (p + 1) as f64 / OVERSAMPLING as f64);
                // The window read through the ring's first copy, then the
                // partials over it in order. (Written as one loop reading
                // `history[at % HISTORY]` into `parts[k % 4]`, rustc 1.96
                // miscompiles it on aarch64 at opt-level 2 and above: other
                // sums, while the same code at opt-level 1, or on x86_64,
                // or on nightly gives these.)
                let window: [f32; 2 * HALF_TAPS] = core::array::from_fn(|k| {
                    limiter.history[(limiter.frame + HISTORY - (2 * HALF_TAPS - 1) + k) % HISTORY]
                });
                let mut parts = [0.0f32; 4];
                for (k, (tap, x)) in taps.iter().zip(window).enumerate() {
                    parts[k % 4] += *tap as f32 * x;
                }
                let y = (parts[0] + parts[1]) + (parts[2] + parts[3]);
                peak = peak.max(y.abs());
            }
            assert_eq!(
                limiter.interval_peak().to_bits(),
                peak.to_bits(),
                "sample {n}"
            );
        }
    }

    /// The running minimum is the least of the last `window` values,
    /// whatever the ring's position.
    #[test]
    fn the_running_minimum_is_the_least_of_its_window() {
        for window in [1usize, 2, 3, 64, 113] {
            let mut minimum = MinWindow::default();
            minimum.allocate(window);
            let mut noise = lcg(window as u32);
            let mut pushed = Vec::new();
            for n in 0..20 * window + 7 {
                // Runs of equal and of falling values exercise the drops.
                let value = match n % 5 {
                    0 => 0.5,
                    1 => 1.0 - n as f32 * 1e-4,
                    _ => noise().abs(),
                };
                pushed.push(value);
                let from = pushed.len().saturating_sub(window);
                let least = pushed[from..].iter().copied().fold(f32::INFINITY, f32::min);
                assert_eq!(minimum.push(value), least, "window {window}, push {n}");
            }
        }
    }
}
