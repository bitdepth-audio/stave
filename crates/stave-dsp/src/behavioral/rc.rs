//! NonlinearRc — one-state implicit stage (diode + capacitor),
//! warm-started Newton per tick.
use crate::behavioral::curve::Curve;
use crate::kernel::node::{Stage, Tail};
use crate::primitives::solve::NewtonStats;
use crate::units::ms;
use crate::units::Seconds;

/// A clipper's charge time, conduction threshold and knee hardness
/// (higher = more abrupt, more diode-like).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RcClipperConfig {
    pub tau_ms: f32,
    pub threshold: f32,
    pub hardness: f32,
}

/// Circuit arrangement of the one-state stage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RcTopology {
    /// Series: cap charged THROUGH the nonlinearity by (x − v);
    /// output = x − v (voltage across the nonlinearity). The 808-style
    /// history-dependent clip.
    Series,
    /// Shunt feedback (Tube-Screamer class): cap driven by the input
    /// current, discharged through the nonlinearity of v itself;
    /// output = x + v. Since the diodes bound |v| ≈ threshold, the
    /// output never drops below the dry signal — the TS "always at
    /// least unity" boost-plus-clip character.
    Shunt { input_gain: f64 },
}

/// `τ·dv/dt = i(x − v)` where `i(·)` is a tabulated conductance curve and
/// `v` is the state (capacitor voltage). Discretised implicitly
/// (backward Euler) and solved per tick by warm-started Newton — the
/// triode load-line trick plus one state. The output is the voltage
/// ACROSS the nonlinearity (`x − v`): the history-dependent clip of the
/// Tube-Screamer/808 family, where the cap charges THROUGH the diode's
/// conduction so the effective threshold moves with what came before.
///
/// # Models
///
/// One capacitor charged through a monotone conductance: the
/// history-dependent clip of a diode-and-cap stage, with no claim to a
/// particular schematic (the circuit-layer clippers are
/// [`DiodeClipper`](crate::circuit::topologies::diode_clipper::DiodeClipper)
/// and [`OpAmpClipper`](crate::circuit::topologies::opamp_clipper::OpAmpClipper)).
///
/// # Derivation
///
/// The ODE `τ·dv/dt = i(x − v)` (series) or `τ·dv/dt = g·x − i(v)`
/// (shunt), backward Euler, the conductance a power-law knee plus a 5 %
/// leak, tabulated on a [`Curve`].
///
/// # Verified
///
/// `crates/stave-dsp/src/behavioral/rc/tests.rs::series_stage_matches_backward_euler_and_the_ode`:
/// the diode preset within 1e-4 of backward Euler on the analytic law
/// (bisection-solved), and within 0.03 of full scale of the continuous
/// ODE (RK4, 64 substeps) on a driven 200 Hz sine.
///
/// # Cost
///
/// Datasheet `"NonlinearRc (diode, Newton)"`; the shunt form is one
/// Newton step.
///
/// # Aliasing
///
/// None handled; the capacitor smooths the clip's edges but the knee
/// still folds. Expects an oversampled region when driven hard.
///
/// # Valid ranges
///
/// `tau_ms > 0`, `threshold > 0`, hardness ≥ 1 (diode) or ≥ 2 (shunt),
/// all debug-asserted. The tables span ±8 (series) and ±2 (shunt) across
/// the conductance; beyond them the curve holds its edge value.
#[derive(Clone)]
pub struct NonlinearRc {
    i_curve: Curve,
    tau_ms: f32,
    topology: RcTopology,
    /// k = dt/τ at the prepared rate.
    k: f64,
    /// The prepared rate (0 until `prepare`) — in-place re-voices
    /// ([`set_ts_feedback_clipper`](Self::set_ts_feedback_clipper))
    /// recompute `k` from it without a state-dumping re-prepare.
    sample_rate: f64,
    v: f64,
    stats: NewtonStats,
}

/// The most Newton steps a series solve takes.
const SERIES_ITERATIONS: u32 = 8;
/// A step under this ends a solve at once.
const CONVERGED_STEP: f64 = 1e-7;
/// The steps after which a series solve may stop at [`SETTLED_STEP`]:
/// Newton capped at two iterations wherever two are enough.
///
/// Measured (M1, the bench's diode clipper, τ 0.35 ms): 2.82 steps a
/// sample became 2, 267 cycles became 185, and the output moved
/// on 513 of 252 000 samples by at most −136.5 dB of the signal's RMS
/// (sines at 220 Hz and 3 kHz and noise, −40 to +12 dBFS). A bare cap
/// of two is not safe across the stage's range: at τ 0.05 ms it left
/// −66 dB. So the cap is taken only where the second step shows the
/// solve has settled; a stiffer setting iterates on as before. (The
/// catalog's stiffest corner, τ 0.01 ms with threshold 0.01 and
/// hardness 8, runs out of [`SERIES_ITERATIONS`] with or without this.)
/// `tests::two_steps_stay_within_the_bound_of_the_full_solve` holds the
/// deviation under −130 dB over that sweep at five settings.
const SETTLED_AFTER: u32 = 2;
/// The second or a later step ends the solve when it is under this and
/// shrinking fast enough that the next (about this step times its ratio
/// to the one before) would be under [`CONVERGED_STEP`]: Newton is
/// quadratic here (measured: at most 2.2e-11 not taken after a 5.7e-5
/// step).
const SETTLED_STEP: f64 = 1e-4;

impl NonlinearRc {
    pub fn stats(&self) -> NewtonStats {
        self.stats
    }

    /// Generic stage from a conductance shape (odd, monotone ⇒ Newton is
    /// globally stable: F'(v) = 1 + k·i′ ≥ 1).
    pub fn from_conductance(tau: Seconds, i: impl FnMut(f64) -> f64) -> Self {
        let tau_ms = tau.to_ms() as f32;
        let mut c = Curve::flat();
        let mut i = i;
        c.rebuild(-8.0, 8.0, 0.0, &mut i);
        Self {
            i_curve: c,
            tau_ms,
            topology: RcTopology::Series,
            k: 0.0,
            sample_rate: 0.0,
            v: 0.0,
            stats: NewtonStats::default(),
        }
    }

    /// Tube-Screamer-class stage: op-amp shunt feedback — the cap is
    /// driven by the input current (`input_gain` ≈ the stage's boost) and
    /// discharged through the diode pair, so the clip threshold rides on
    /// history and the output floor is the dry signal.
    pub fn ts_feedback_clipper(config: &RcClipperConfig, input_gain: f32) -> Self {
        let mut rc = Self {
            i_curve: Curve::flat(),
            tau_ms: 1.0,
            topology: RcTopology::Series,
            k: 0.0,
            sample_rate: 0.0,
            v: 0.0,
            stats: NewtonStats::default(),
        };
        rc.set_ts_feedback_clipper(config, input_gain);
        rc
    }

    /// Re-voice the Tube-Screamer stage IN PLACE — block-rate safe, no
    /// allocation, and the cap state `v` is KEPT (a knob move must not
    /// dump the charge history mid-note).
    pub fn set_ts_feedback_clipper(&mut self, config: &RcClipperConfig, input_gain: f32) {
        let RcClipperConfig {
            tau_ms,
            threshold,
            hardness,
        } = *config;
        debug_assert!(
            tau_ms > 0.0 && threshold > 0.0,
            "τ and threshold must be positive"
        );
        debug_assert!(
            hardness >= 2.0 && input_gain >= 0.0,
            "steep conduction needs h ≥ 2"
        );
        let th = threshold as f64;
        let h = hardness as f64;
        // STEEP power-law conduction (diode-like): past ±th the current
        // rises as t^h, so the equilibrium voltage pins near the
        // threshold regardless of drive (v_eq ≈ th·(g·x)^(1/h)) — the
        // series preset's softer curve would let v walk far past it.
        // Tight ±2 domain for table resolution where the state lives.
        self.i_curve.rebuild(-2.0, 2.0, 0.0, move |u: f64| {
            let t = u / th;
            t.signum() * t.abs().powf(h) + 0.05 * u
        });
        self.tau_ms = tau_ms;
        self.topology = RcTopology::Shunt {
            input_gain: input_gain as f64,
        };
        if self.sample_rate > 0.0 {
            self.k = 1.0 / (self.tau_ms as f64 * 1e-3 * self.sample_rate);
        }
    }

    /// Diode-pair preset: conduction turns on past ±`threshold` with the
    /// given knee hardness (higher = more abrupt, more diode-like).
    pub fn diode_clipper(config: &RcClipperConfig) -> Self {
        let mut rc = Self::from_conductance(
            ms(f64::from(Seconds::new(f64::from(config.tau_ms) / 1e3))),
            |u| u,
        );
        rc.set_diode_clipper(config);
        rc
    }

    /// Re-voice the diode pair in place: no allocation, cap state kept.
    pub fn set_diode_clipper(&mut self, config: &RcClipperConfig) {
        let RcClipperConfig {
            tau_ms,
            threshold,
            hardness,
        } = *config;
        debug_assert!(
            tau_ms > 0.0 && threshold > 0.0,
            "τ and threshold must be positive"
        );
        debug_assert!(hardness >= 1.0, "hardness below 1 is not a clipper");
        let th = threshold as f64;
        let h = hardness as f64;
        // A small linear leak in parallel (the bleed resistor every real
        // circuit has): without it the cap cannot discharge through a
        // non-conducting diode and the state latches forever.
        const LEAK: f64 = 0.05;
        self.i_curve.rebuild(-8.0, 8.0, 0.0, move |u: f64| {
            let t = u / th;
            t.signum() * (t.abs().powf(h) / (1.0 + t.abs().powf(h - 1.0))) + LEAK * u
        });
        self.tau_ms = tau_ms;
        self.topology = RcTopology::Series;
        if self.sample_rate > 0.0 {
            self.k = 1.0 / (self.tau_ms as f64 * 1e-3 * self.sample_rate);
        }
    }

    /// The series stage's backward-Euler state for input `x` from the
    /// state `v0`: Newton from `v0` on `F(v) = v − v0 − k·i(x − v)`
    /// (`F′ = 1 + k·i′ ≥ 1`), at most [`SERIES_ITERATIONS`] steps,
    /// ending at a step under [`CONVERGED_STEP`], or from the
    /// [`SETTLED_AFTER`]th on at one under `settled` (the stage passes
    /// [`SETTLED_STEP`]; the tests' full solve passes 0). Returns the
    /// state, the steps taken and the last step.
    #[inline]
    fn series(&self, x: f64, v0: f64, settled: f64) -> (f64, u32, f64) {
        let (mut v, mut iterations, mut step) = (v0, 0, 0.0);
        let mut before = f64::INFINITY;
        while iterations < SERIES_ITERATIONS {
            let (i, di) = self.i_and_slope(x - v);
            let f = v - v0 - self.k * i;
            let fp = 1.0 + self.k * di;
            step = f / fp;
            v -= step;
            iterations += 1;
            let size = step.abs();
            // Settled: this step is small, and by how fast the steps are
            // shrinking the next would be under the converged size.
            let settled = size < settled && size * size < CONVERGED_STEP * before;
            if size < CONVERGED_STEP || (iterations >= SETTLED_AFTER && settled) {
                break;
            }
            before = size;
        }
        (v, iterations, step)
    }

    #[inline]
    fn i_and_slope(&self, u: f64) -> (f64, f64) {
        // The segment's ANALYTIC derivative, from the same fetch as
        // the value — one table walk instead of three (the finite
        // difference this replaced was 22% of a diode-clipper chain's
        // cost, sampled), and it is the true df/dx of the curve
        // Newton is actually solving. Clamped ≥ 0: the conductance
        // shapes are monotone by contract, and F' = 1 + k·i' ≥ 1
        // keeps Newton globally stable.
        let (i, di) = self.i_curve.f_and_slope_at(u);
        (i, di.max(0.0))
    }
}

impl Stage for NonlinearRc {
    fn prepare(&mut self, sample_rate: f32) {
        debug_assert!(sample_rate > 0.0, "sample rate must be positive");
        self.sample_rate = f64::from(sample_rate);
        self.k = 1.0 / (self.tau_ms as f64 * 1e-3 * self.sample_rate);
        self.v = 0.0;
        self.stats = NewtonStats::default();
    }
    fn reset(&mut self) {
        self.v = 0.0;
    }
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let x = x as f64;
        let v0 = self.v;
        let mut v = v0;
        match self.topology {
            // Backward Euler: v = v0 + k·i(x − v); Newton on
            // F(v) = v − v0 − k·i(x − v), F′(v) = 1 + k·i′ ≥ 1.
            RcTopology::Series => {
                let (v, iterations, step) = self.series(x, v0, SETTLED_STEP);
                self.stats
                    .record(iterations, step.abs() < SETTLED_STEP, step);
                self.v = v;
                (x - v) as f32
            }
            // v = v0 + k·(g·x − i(v)); Newton on
            // F(v) = v − v0 − k·(g·x − i(v)), F′(v) = 1 + k·i′(v) ≥ 1.
            // Semi-implicit: one
            // Newton step from the warm state is the semi-implicit
            // Euler discretization of the cap ODE; k = 1/(tau*fs)
            // ~ 3e-3 makes it unconditionally stable (F' >= 1) and
            // the iterated solve was refining digits the state
            // forgets within its own tau. Measured against the
            // 3-iteration solve on a DI recording: null −68 dB rms /
            // −58 dB peak (a slow bias in the cap state, masked under
            // program); a guarded second step did not improve the
            // null. One iteration is the discretization, not an
            // approximation of a better one.
            RcTopology::Shunt { input_gain } => {
                let (i, di) = self.i_and_slope(v);
                let f = v - v0 - self.k * (input_gain * x - i);
                let fp = 1.0 + self.k * di;
                let step = f / fp;
                v -= step;
                self.stats.record(1, true, step);
                self.v = v;
                (x + v) as f32
            }
        }
    }
    /// The capacitor discharges through the curve's small-signal
    /// conductance: time constant τ / i′(0).
    fn tail(&self) -> Tail {
        let (_, slope) = self.i_and_slope(0.0);
        if slope <= 0.0 {
            return Tail::Infinite;
        }
        Tail::from_time_constant(
            Seconds::new(f64::from(self.tau_ms) * 1e-3 / slope),
            self.sample_rate as f32,
        )
    }
}

#[cfg(test)]
mod tests;
