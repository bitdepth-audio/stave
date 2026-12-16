//! Hysteresis — path-dependent magnetization (tape/transformer).
use crate::kernel::node::{Stage, Tail};
use crate::primitives::filters::one_pole::DcBlocker;
use crate::units::hz;

/// The Jiles-Atherton split, behaviourally: a reversible part follows
/// the anhysteretic curve instantly; the irreversible part (remanence)
/// approaches it at a rate proportional to signal motion, opening a
/// frequency-independent loop. AC-coupled (5 Hz) so remanence doesn't
/// linger into silence.
///
/// # Models
///
/// A hysteresis loop with no hardware claim: an anhysteretic `tanh`
/// plus a remanent part that chases it per unit of input travelled.
/// The circuit-layer model of a real core is
/// [`JilesAtherton`](crate::circuit::devices::magnetic::JilesAtherton).
///
/// # Derivation
///
/// Jiles and Atherton's reversible/irreversible split (1986), reduced
/// to one first-order update `m += (tanh(drive·x) − m) · min(rate·|Δx|, 1)`;
/// constants chosen by ear, not fitted to a material.
///
/// # Verified
///
/// `crates/stave-dsp/src/behavioral/hysteresis/tests.rs::the_loop_opens_with_depth_and_follows_the_path_not_the_speed`:
/// the loop opens, widens with depth, and keeps its width within 2 %
/// when the same triangle runs at half the speed.
///
/// # Cost
///
/// Datasheet `"Hysteresis"`.
///
/// # Aliasing
///
/// None handled: the `tanh` and the loop's corners add harmonics. Run
/// it inside an oversampled region when driven hard.
///
/// # Valid ranges
///
/// `drive > 0` (debug-asserted; output is normalised by `drive`, floored
/// at 0.05), `depth` in 0–1. The loop depends on the input's path, so it
/// is the same at any sample rate; the DC blocker sits at 5 Hz.
#[derive(Clone)]
pub struct Hysteresis {
    drive: f32,
    /// 0 = none (pure anhysteretic), 1 = wide loop.
    depth: f32,
    reversible: f32,
    hyst_rate: f32,
    mag: f32,
    last_x: f32,
    dc: DcBlocker,
}

impl Hysteresis {
    pub fn new(drive: f32, depth: f32) -> Self {
        debug_assert!(drive > 0.0, "drive must be positive");
        let mut h = Self {
            drive,
            depth: 0.0,
            reversible: 0.4,
            hyst_rate: 30.0,
            mag: 0.0,
            last_x: 0.0,
            dc: DcBlocker::new(hz(5.0)),
        };
        h.set_depth(depth);
        h
    }
    pub fn set_depth(&mut self, depth: f32) {
        debug_assert!((0.0..=1.0).contains(&depth), "depth {depth}");
        self.depth = depth;
        // Deeper ⇒ slower path-approach ⇒ wider loop.
        self.hyst_rate = 30.0 * (1.0 - 0.9 * self.depth).powi(2) + 1.5;
    }
    pub fn set_drive(&mut self, drive: f32) {
        debug_assert!(drive > 0.0, "drive must be positive");
        self.drive = drive;
    }
}

impl Stage for Hysteresis {
    fn prepare(&mut self, sample_rate: f32) {
        self.dc.prepare(sample_rate);
        self.reset();
    }
    fn reset(&mut self) {
        self.mag = 0.0;
        self.last_x = 0.0;
        self.dc.reset();
    }
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let an = (self.drive * x).tanh();
        let dx = (x - self.last_x).abs();
        let step = (self.hyst_rate * dx).min(1.0);
        self.mag = crate::kernel::denormal::feedback(self.mag + (an - self.mag) * step);
        self.last_x = x;
        // Small-signal normalised (÷drive): unity below the knee, so a
        // host can fade the stage in without a level jump.
        let y = (self.reversible * an + (1.0 - self.reversible) * self.mag) / self.drive.max(0.05);
        self.dc.tick(y)
    }
    /// Remanence freezes when the input stops moving; the DC blocker
    /// drains what it leaves at the output.
    fn tail(&self) -> Tail {
        self.dc.tail()
    }
}

#[cfg(test)]
mod tests;
