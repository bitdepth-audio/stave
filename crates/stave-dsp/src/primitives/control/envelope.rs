//! Envelope follower: a one-pole that rises at the attack rate and falls at
//! the release rate. It follows its input as given — rectify first for a
//! peak envelope, pass a gain trajectory to smooth one.
//!
//! An optional slow release runs a second state in parallel (same attack,
//! longer release) and the follower reports the larger of the two: the
//! two-stage release of an opto cell (LA-2A T4) — a fast initial drop,
//! then a long tail.

use crate::kernel::control::Source;
use crate::kernel::node::{Stage, Tail};
use crate::primitives::control::lag::Lag;
use crate::units::{ms, Seconds};

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct EnvelopeTimes {
    pub attack_ms: f32,
    pub release_ms: f32,
    pub slow_release_ms: Option<f32>,
}

/// Two [`Lag`]s on one input: the fast stage rises at the attack and
/// falls at the release; the slow stage, when there is one, shares the
/// attack and falls at the slow release.
#[derive(Copy, Clone, Debug)]
pub struct EnvelopeFollower {
    times: EnvelopeTimes,
    sample_rate: f32,
    fast: Lag,
    slow: Option<Lag>,
}

impl EnvelopeFollower {
    /// A follower with `times`, runnable at 48 kHz before `prepare`.
    pub fn new(times: EnvelopeTimes) -> Self {
        let mut f = Self {
            times,
            sample_rate: 48_000.0,
            fast: Lag::new(ms(0.0), ms(0.0)),
            slow: None,
        };
        f.set_times(times);
        f
    }

    pub fn times(&self) -> EnvelopeTimes {
        self.times
    }

    /// State kept.
    pub fn set_times(&mut self, times: EnvelopeTimes) {
        self.set_attack(ms(f64::from(times.attack_ms)));
        self.set_release(ms(f64::from(times.release_ms)));
        self.set_slow_release(times.slow_release_ms.map(|t| ms(f64::from(t))));
    }

    pub fn set_attack(&mut self, attack: Seconds) {
        self.times.attack_ms = Self::held(attack);
        self.retime();
    }

    pub fn set_release(&mut self, release: Seconds) {
        self.times.release_ms = Self::held(release);
        self.retime();
    }

    /// `None` switches the slow stage off.
    pub fn set_slow_release(&mut self, slow_release: Option<Seconds>) {
        self.times.slow_release_ms = slow_release.map(Self::held);
        match self.slow {
            Some(_) if slow_release.is_some() => {}
            _ => self.slow = slow_release.map(|_| self.stage()),
        }
        self.retime();
    }

    /// A time constant as the follower holds it, in f32 milliseconds.
    /// Zero follows instantly.
    fn held(time: Seconds) -> f32 {
        let ms = time.to_ms() as f32;
        debug_assert!(ms >= 0.0, "time constant {ms} ms");
        ms
    }

    /// A stage at rest at the follower's rate.
    fn stage(&self) -> Lag {
        let mut lag = Lag::new(ms(0.0), ms(0.0));
        lag.prepare(self.sample_rate);
        lag
    }

    /// Both stages' coefficients from the held times (state kept).
    fn retime(&mut self) {
        let attack = ms(f64::from(self.times.attack_ms));
        self.fast
            .set_times(attack, ms(f64::from(self.times.release_ms)));
        if let (Some(slow), Some(release)) = (&mut self.slow, self.times.slow_release_ms) {
            slow.set_times(attack, ms(f64::from(release)));
        }
    }
}

impl Stage for EnvelopeFollower {
    /// Rate-dependent coefficients from the stored times; state cleared.
    fn prepare(&mut self, sample_rate: f32) {
        debug_assert!(sample_rate > 0.0, "sample rate must be positive");
        self.sample_rate = sample_rate;
        self.fast.prepare(sample_rate);
        if let Some(slow) = &mut self.slow {
            slow.prepare(sample_rate);
        }
    }

    fn reset(&mut self) {
        self.fast.reset();
        if let Some(slow) = &mut self.slow {
            slow.reset();
        }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let fast = self.fast.tick(x);
        match &mut self.slow {
            Some(slow) => fast.max(slow.tick(x)),
            None => fast,
        }
    }

    /// The slowest release, to −120 dB.
    fn tail(&self) -> Tail {
        let release = self.fast.fall_tail();
        match &self.slow {
            Some(slow) => release.max(slow.fall_tail()),
            None => release,
        }
    }
}

impl Source for EnvelopeFollower {
    fn state(&self) -> f32 {
        match &self.slow {
            Some(slow) => self.fast.state().max(slow.state()),
            None => self.fast.state(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follower(attack_ms: f32, release_ms: f32, slow_release_ms: Option<f32>) -> EnvelopeFollower {
        let mut f = EnvelopeFollower::new(EnvelopeTimes {
            attack_ms,
            release_ms,
            slow_release_ms,
        });
        f.prepare(48_000.0);
        f
    }

    #[test]
    fn one_time_constant_reaches_one_minus_one_over_e() {
        let mut f = follower(10.0, 10.0, None);
        let tau = 480;
        for _ in 0..tau {
            f.tick(1.0);
        }
        assert!(
            (f.state() - (1.0 - (-1.0f32).exp())).abs() < 1e-3,
            "{}",
            f.state()
        );
    }

    #[test]
    fn zero_attack_follows_instantly() {
        let mut f = follower(0.0, 50.0, None);
        assert_eq!(f.tick(0.7), 0.7);
    }

    #[test]
    fn the_slow_stage_holds_the_tail_the_fast_stage_drops() {
        let (mut single, mut dual) = (follower(1.0, 20.0, None), follower(1.0, 20.0, Some(400.0)));
        for _ in 0..4_800 {
            single.tick(1.0);
            dual.tick(1.0);
        }
        for _ in 0..4_800 {
            single.tick(0.0);
            dual.tick(0.0);
        }
        assert!(
            single.state() < 0.01,
            "e^-5 after five fast time constants: {}",
            single.state()
        );
        assert!(dual.state() > 0.7, "{}", dual.state());
    }

    /// Each stage is a [`Lag`] (attack its rise, release its fall), bit
    /// for bit: the fast stage alone without a slow release, the larger
    /// of the two with one. Signed and tiny inputs, instant and long
    /// times, every rate, and a release moved mid-stream.
    #[test]
    fn each_stage_is_a_lag_bit_for_bit() {
        use crate::primitives::control::lag::Lag;
        use crate::primitives::random::Xorshift32;
        let mut rng = Xorshift32::new(0x1a6);
        for case in 0..300 {
            let mut time = || match rng.next_u32() % 4 {
                0 => 0.0,
                _ => 10f32.powf(4.0 * rng.next_unit() - 1.0),
            };
            let (attack, release, slow, moved) = (time(), time(), time(), time());
            let rate = [8_000.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0][case % 5];
            let lag = |rise: f32, fall: f32| Lag::new(ms(f64::from(rise)), ms(f64::from(fall)));
            let mut single = follower(attack, release, None);
            let mut dual = follower(attack, release, Some(slow));
            let (mut fast, mut tail) = (lag(attack, release), lag(attack, slow));
            for s in [
                &mut single as &mut dyn Stage,
                &mut dual,
                &mut fast,
                &mut tail,
            ] {
                s.prepare(rate);
            }
            for i in 0..1_500 {
                if i == 700 {
                    single.set_release(ms(f64::from(moved)));
                    dual.set_release(ms(f64::from(moved)));
                    fast.set_times(ms(f64::from(attack)), ms(f64::from(moved)));
                }
                let x = match (i / 100) % 4 {
                    0 => rng.next_bipolar(),
                    1 => rng.next_unit(),
                    2 => 0.0,
                    _ => rng.next_bipolar() * 1e-30,
                };
                let (f, t) = (fast.tick(x), tail.tick(x));
                assert_eq!(
                    single.tick(x).to_bits(),
                    f.to_bits(),
                    "case {case}, sample {i}"
                );
                assert_eq!(
                    dual.tick(x).to_bits(),
                    f.max(t).to_bits(),
                    "case {case}, sample {i}"
                );
                assert_eq!(single.state().to_bits(), fast.state().to_bits());
            }
        }
    }
}
