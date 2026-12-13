//! First-order sections: the one-pole lowpass/highpass, its smoothing
//! coefficient, and the DC blocker.

use crate::kernel::denormal;
use crate::kernel::node::{Stage, Tail};
use crate::units::{Hz, Seconds};

/// The per-sample step of a one-pole toward its target for a time
/// constant `tau` at `sample_rate`: `1 − e^(−1/(seconds·fs))`.
/// After one time constant a step input has covered `1 − 1/e` (63 %) of
/// the way. Zero or negative times follow instantly (coefficient 1).
///
/// The one formula every smoother, envelope and lag in the crate uses:
/// `y += tau_coeff(Seconds::new(f64::from(τ)), fs) · (x − y)`.
#[inline]
pub fn tau_coeff(tau: Seconds, sample_rate: f32) -> f32 {
    let seconds = tau.get() as f32;
    if seconds <= 0.0 {
        return 1.0;
    }
    debug_assert!(sample_rate > 0.0, "sample rate must be positive");
    1.0 - (-1.0 / (seconds * sample_rate)).exp()
}

/// [`tau_coeff`] in `f64`, for recursions whose pole sits so close to
/// unity (slow RCs at oversampled rates) that `f32` would quantize the
/// time constant.
#[inline]
pub fn tau_coeff64(tau: Seconds, sample_rate: f64) -> f64 {
    let seconds = tau.get();
    if seconds <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (seconds * sample_rate)).exp()
}

/// Which side of the corner a [`OnePole`] passes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OnePoleMode {
    Lowpass,
    Highpass,
}

/// A 6 dB/octave lowpass or highpass with a matched pole: the lowpass is
/// `y += a·(x − y)`, `a = 1 − e^(−2π·hz/fs)` (−3 dB at the corner); the
/// highpass is the input minus that lowpass, so the two modes sum to the
/// input exactly (it reads −3.6 dB at the corner).
#[derive(Copy, Clone, Debug)]
pub struct OnePole {
    mode: OnePoleMode,
    hz: f32,
    sample_rate: f32,
    a: f32,
    y: f32,
}

impl OnePole {
    pub fn new(mode: OnePoleMode, cutoff: Hz) -> Self {
        let mut f = Self {
            mode,
            hz: cutoff.get(),
            sample_rate: 48_000.0,
            a: 1.0,
            y: 0.0,
        };
        f.set_frequency(cutoff);
        f
    }

    pub fn lowpass(cutoff: Hz) -> Self {
        Self::new(OnePoleMode::Lowpass, cutoff)
    }

    pub fn highpass(cutoff: Hz) -> Self {
        Self::new(OnePoleMode::Highpass, cutoff)
    }

    /// Move the corner (state kept). Held below 0.49·fs.
    pub fn set_frequency(&mut self, cutoff: Hz) {
        let hz = cutoff.get();
        debug_assert!(hz >= 0.0, "corner {hz} Hz");
        self.hz = hz;
        let hz = hz.clamp(0.0, 0.49 * self.sample_rate);
        self.a = 1.0 - (-core::f32::consts::TAU * hz / self.sample_rate).exp();
    }

    /// The corner.
    pub const fn frequency(&self) -> Hz {
        Hz::new(self.hz)
    }

    /// Move the clock (state kept): the coefficient follows the new
    /// rate at the same corner. For a section inside a clock domain that
    /// moves while it plays (a pulled tape clock); [`Stage::prepare`] is
    /// this and a [`reset`](Stage::reset).
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        debug_assert!(sample_rate > 0.0, "sample rate must be positive");
        self.sample_rate = sample_rate;
        self.set_frequency(Hz::new(self.hz));
    }
}

impl Stage for OnePole {
    fn prepare(&mut self, sample_rate: f32) {
        self.set_sample_rate(sample_rate);
        self.reset();
    }
    fn reset(&mut self) {
        self.y = 0.0;
    }
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        self.y = denormal::feedback(self.y + self.a * (x - self.y));
        match self.mode {
            OnePoleMode::Lowpass => self.y,
            OnePoleMode::Highpass => x - self.y,
        }
    }
    fn process(&mut self, block: &mut [f32]) {
        let a = self.a;
        let mut y = self.y;
        match self.mode {
            OnePoleMode::Lowpass => {
                for s in block {
                    y = denormal::feedback(y + a * (*s - y));
                    *s = y;
                }
            }
            OnePoleMode::Highpass => {
                for s in block {
                    let x = *s;
                    y = denormal::feedback(y + a * (x - y));
                    *s = x - y;
                }
            }
        }
        self.y = y;
    }
    fn tail(&self) -> Tail {
        Tail::from_pole(f64::from(1.0 - self.a))
    }
}

/// Removes DC: `y = x − x₁ + R·y₁`, a zero at DC and a pole at
/// `R = e^(−2π·hz/fs)` just inside it. State and coefficient are `f64`:
/// a 5 Hz pole at 4× rates sits ~1.6e-4 from unity, where `f32`
/// quantizes the corner and the recursion leaves a low-frequency error
/// floor.
#[derive(Copy, Clone, Debug)]
pub struct DcBlocker {
    hz: f32,
    sample_rate: f32,
    r: f64,
    x1: f64,
    y1: f64,
}

impl Default for DcBlocker {
    /// A 5 Hz corner: below the audio band, fast enough to clear an
    /// operating-point shift in a fraction of a second.
    fn default() -> Self {
        Self::new(Hz::new(5.0))
    }
}

impl DcBlocker {
    pub fn new(corner: Hz) -> Self {
        let mut d = Self {
            hz: corner.get(),
            sample_rate: 48_000.0,
            r: 0.0,
            x1: 0.0,
            y1: 0.0,
        };
        d.set_frequency(corner);
        d
    }

    /// Move the corner (state kept).
    pub fn set_frequency(&mut self, corner: Hz) {
        let hz = corner.get();
        self.hz = hz;
        self.r = (-2.0 * core::f64::consts::PI * f64::from(hz) / f64::from(self.sample_rate)).exp();
    }

    /// Move the clock (state kept), as [`OnePole::set_sample_rate`].
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        debug_assert!(sample_rate > 0.0, "sample rate must be positive");
        self.sample_rate = sample_rate;
        self.set_frequency(Hz::new(self.hz));
    }
}

impl Stage for DcBlocker {
    fn prepare(&mut self, sample_rate: f32) {
        self.set_sample_rate(sample_rate);
        self.reset();
    }
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let out = f64::from(x) - self.x1 + self.r * self.y1;
        self.x1 = f64::from(x);
        self.y1 = denormal::feedback64(out);
        out as f32
    }
    fn process(&mut self, block: &mut [f32]) {
        let r = self.r;
        let (mut x1, mut y1) = (self.x1, self.y1);
        for s in block {
            let x = f64::from(*s);
            let out = x - x1 + r * y1;
            x1 = x;
            y1 = denormal::feedback64(out);
            *s = out as f32;
        }
        self.x1 = x1;
        self.y1 = y1;
    }
    fn tail(&self) -> Tail {
        Tail::from_pole(self.r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::{hz, seconds};

    #[test]
    fn tau_coeff_covers_63_percent_in_one_time_constant() {
        let fs = 48_000.0;
        let a = tau_coeff(seconds(0.010), fs);
        let mut y = 0.0f32;
        for _ in 0..480 {
            y += a * (1.0 - y);
        }
        assert!((y - (1.0 - (-1.0f32).exp())).abs() < 1e-3, "{y}");
        assert_eq!(tau_coeff(seconds(0.0), fs), 1.0);
    }

    #[test]
    fn a_moving_clock_re_voices_without_a_reset() {
        let mut moved = OnePole::lowpass(hz(500.0));
        moved.prepare(48_000.0);
        for _ in 0..64 {
            moved.tick(1.0);
        }
        let held = moved.tick(1.0);
        moved.set_sample_rate(24_000.0);
        // The state survives the move; the coefficient is the new rate's.
        let mut fresh = OnePole::lowpass(hz(500.0));
        fresh.prepare(24_000.0);
        let a = fresh.tick(1.0);
        assert_eq!(moved.tick(1.0), held + a * (1.0 - held));

        let mut dc = DcBlocker::new(hz(20.0));
        dc.prepare(48_000.0);
        dc.tick(1.0);
        dc.set_sample_rate(96_000.0);
        assert_ne!(dc.tick(1.0), 0.0, "the blocker's state survives the move");
    }

    #[test]
    fn one_pole_corner_is_minus_3_db_and_modes_sum_to_the_input() {
        let fs = 48_000.0f32;
        let hz = 1_000.0f32;
        let gain = |mode: OnePoleMode| {
            let mut f = OnePole::new(mode, Hz::new(hz));
            f.prepare(fs);
            let (mut acc_in, mut acc_out) = (0.0f64, 0.0f64);
            for i in 0..48_000 {
                let x = (core::f32::consts::TAU * hz * i as f32 / fs).sin();
                let y = f.tick(x);
                if i > 4_800 {
                    acc_in += f64::from(x * x);
                    acc_out += f64::from(y * y);
                }
            }
            10.0 * (acc_out / acc_in).log10()
        };
        // The matched-pole lowpass is −3.0 dB at the corner well below
        // Nyquist; its complement (input − lowpass) measures −3.6 dB.
        let (lp, hp) = (gain(OnePoleMode::Lowpass), gain(OnePoleMode::Highpass));
        assert!((lp + 3.0).abs() < 0.1, "lowpass {lp:.2} dB");
        assert!((hp + 3.6).abs() < 0.1, "highpass {hp:.2} dB");
        let (mut lp, mut hp) = (
            OnePole::lowpass(Hz::new(300.0)),
            OnePole::highpass(Hz::new(300.0)),
        );
        lp.prepare(fs);
        hp.prepare(fs);
        for i in 0..1_000 {
            let x = ((i * 7919) % 101) as f32 / 50.0 - 1.0;
            assert!((lp.tick(x) + hp.tick(x) - x).abs() < 1e-6);
        }
    }

    #[test]
    fn dc_blocker_removes_dc_and_passes_audio() {
        let mut d = DcBlocker::default();
        d.prepare(48_000.0);
        let mut y = 0.0;
        for _ in 0..48_000 {
            y = d.tick(0.5);
        }
        assert!(y.abs() < 1e-6, "DC left: {y}");
        let Tail::Samples(n) = d.tail() else { panic!() };
        // 5 Hz pole: τ = 1/(2π·5) s → 13.8 τ ≈ 0.44 s.
        assert!((20_000..22_000).contains(&n), "{n}");
        d.reset();
        let mut peak = 0.0f32;
        for i in 0..4_800 {
            let x = (core::f32::consts::TAU * 1_000.0 * i as f32 / 48_000.0).sin();
            peak = peak.max(d.tick(x).abs());
        }
        assert!((peak - 1.0).abs() < 0.01, "{peak}");
    }

    #[test]
    fn one_pole_tail_matches_its_pole() {
        let mut f = OnePole::lowpass(hz(100.0));
        f.prepare(48_000.0);
        let Tail::Samples(n) = f.tail() else { panic!() };
        let mut y = 1.0f32;
        f.reset();
        // Charge, then count samples until 120 dB down.
        for _ in 0..100_000 {
            f.tick(1.0);
        }
        let mut k = 0u32;
        while y > 1e-6 {
            y = f.tick(0.0);
            k += 1;
        }
        assert!(k.abs_diff(n) <= 2, "measured {k} vs reported {n}");
    }

    #[test]
    fn process_is_bit_identical_to_tick() {
        for mode in [OnePoleMode::Lowpass, OnePoleMode::Highpass] {
            let (mut single, mut blk) =
                (OnePole::new(mode, hz(900.0)), OnePole::new(mode, hz(900.0)));
            single.prepare(48_000.0);
            blk.prepare(48_000.0);
            let mut expected: Vec<f32> = (0..131)
                .map(|i| ((i * 53) % 37) as f32 / 18.0 - 1.0)
                .collect();
            let mut actual = expected.clone();
            for s in &mut expected {
                *s = single.tick(*s);
            }
            blk.process(&mut actual);
            assert_eq!(
                actual.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
            );
        }

        let (mut dc_s, mut dc_b) = (DcBlocker::default(), DcBlocker::default());
        dc_s.prepare(48_000.0);
        dc_b.prepare(48_000.0);
        let mut expected: Vec<f32> = (0..131)
            .map(|i| ((i * 53) % 37) as f32 / 18.0 - 1.0)
            .collect();
        let mut actual = expected.clone();
        for s in &mut expected {
            *s = dc_s.tick(*s);
        }
        dc_b.process(&mut actual);
        assert_eq!(
            actual.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
        );
    }
}
