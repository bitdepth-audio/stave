//! Tabulated 1-D transfer function with antiderivatives — the shared
//! representation every memoryless nonlinearity compiles down to.
//!
//! A `Curve` stores a transfer `f` sampled on a uniform grid over
//! `[x_min, x_max]`, together with its first and second antiderivatives
//! `g1 = ∫f dx` and `g2 = ∫g1 dx` (built by trapezoid integration and
//! referenced to 0 at a caller-chosen rest point `ref_x`, so the ADAA
//! difference-quotient operands stay small and well-conditioned).
//!
//! Design rules, inherited from the triode implementation this was
//! extracted from (and from the LUT-ADAA literature — Gabrielli/Squartini,
//! DAFx 2025):
//!
//!  - **Catmull-Rom (cubic) interpolation, not linear.** Linear
//!    interpolation's piecewise-constant slope puts kinks in the
//!    antiderivatives; the kinks inject spurious odd harmonics that swamp
//!    a curve's genuine low-level harmonic content. C1 continuity removes
//!    the artifact.
//!  - **Or cubic Hermite on value and slope, with exact antiderivatives**
//!    ([`Curve::rebuild_hermite`]), where the source can give its own
//!    slope. Catmull-Rom's error is O(h³) in `f`, its trapezoid `g1`'s
//!    difference quotient only O(h²), and both ripple with the grid: a
//!    small signal spanning a few cells reads the ripple as harmonics (on
//!    the triode stage's table, H4 at −66 dBc on a −20 dB tone where the
//!    circuit has −149). The Hermite cubic is O(h⁴) (`h⁴·f⁗/384`), and
//!    `g1`, `g2` are its exact polynomial integrals (quartic and quintic
//!    per cell), so `g1' = f` and `g2' = g1` hold to rounding and ADAA's
//!    difference quotients see the interpolant itself, not a second
//!    approximation of it. Same four-point fetch, one more column.
//!  - **Physically-correct edge extrapolation.** Past the tabulated range
//!    `f` is held constant, so `g1` continues *linearly* and `g2`
//!    *quadratically*. Clamping the integrals instead would corrupt the
//!    difference quotients for any excursion past the table (e.g. deep
//!    cutoff at high drive).
//!  - **Parameters deform the curve in three tiers.**
//!      1. *Affine* (bias, drive, output gain) — applied outside the table
//!         via [`Curve::framed`]; free, safe to move per sample (slowly).
//!      2. *Linear-in-parameter* (e.g. Chebyshev harmonic weights) —
//!         [`Curve::combine`] rebuilds by weighted sum of basis tables;
//!         integration is linear, so the antiderivatives combine exactly.
//!         No solver, no allocation — block-rate safe.
//!      3. *Structural* (e.g. a different tube's Koren constants) — full
//!         [`Curve::rebuild`] from the source function. Rare; guard it.
//!
//! The affine frame is the contract with program-dependent "memory":
//! `Modulation { bias, drive, gain }` maps 1:1 onto `(offset, in_scale,
//! out_scale)`. ADAA assumes the curve is frozen within one difference
//! quotient — commit frame changes *between* samples, never mid-evaluation
//! (see `Adaa` docs).
//!
//! Storage is inline fixed-size (`CURVE_N` f64 per table) so a rebuild on
//! the audio thread (e.g. a tube-type switch) allocates nothing.

/// Table resolution. 1024 is well past the point where a Catmull-Rom
/// LUT is distinguishable from analytic ADAA (per the DAFx reference,
/// even ~128 is clean for smooth curves).
pub const CURVE_N: usize = 1024;

/// A tabulated transfer + antiderivatives. See module docs.
use std::sync::Arc;

/// The tabulated columns, heap-allocated ONCE at construction: a Curve is
/// ~32 KB of tables, and stages/chains embed several — inline arrays blew
/// test-thread stacks during by-value construction. Rebuilds write in
/// place (no audio-thread allocation after `flat()`/`from_fn`).
#[derive(Clone)]
struct Tables {
    f: [f64; CURVE_N],
    /// df/dx at the nodes (Hermite curves only).
    d: [f64; CURVE_N],
    g1: [f64; CURVE_N],
    g2: [f64; CURVE_N],
    /// Optional auxiliary SENSE column:
    /// a physical observable of the same input (plate current, diode
    /// conduction, grid excess), tabulated alongside the transfer so
    /// modulation drivers can key on physics instead of raw level.
    sense: [f64; CURVE_N],
    /// Cell `i`'s cubic as a reader evaluates it, worked out once when
    /// the curve is built instead of at every read (it was a dozen
    /// operations between a read's table fetch and its polynomial, on
    /// the path a Newton iteration waits for). Hermite: [`cell`]'s
    /// `[a0, a1, a2, a3]` at the curve's cell step. Catmull-Rom:
    /// [`catmull_cell`]'s `[2·p1, c1, c2, c3]`. The same expressions the
    /// readers used, so every read is the value it was.
    cells: [[f64; 4]; CURVE_N],
}

pub struct Curve {
    /// Shared tables: a curve's
    /// tables are immutable between rebuilds, and hot product models
    /// clone curves per stage — Arc turns those clones into
    /// refcount bumps so identical stages READ THE SAME MEMORY.
    /// Measured: ~40 boxed 32 KB table sets per lane cycled every
    /// sample = every interp an L2 round-trip (~36 ns/iteration in
    /// the TS solve). Rebuild copies-on-write (bind-rate, same
    /// alloc class as the Box it replaces).
    t: Arc<Tables>,
    has_sense: bool,
    /// Cubic Hermite on (`f`, `d`) with exact antiderivatives, else
    /// Catmull-Rom on `f` with trapezoid ones (see the module docs).
    hermite: bool,
    x_min: f64,
    x_max: f64,
    inv_step: f64,
    /// `1 / inv_step`: the Hermite cells' step, kept rather than divided
    /// out at every lookup (the same expression, so the same bits).
    cell_step: f64,
}

impl Clone for Curve {
    fn clone(&self) -> Self {
        // Refcount bump: clones SHARE tables until one rebuilds
        // (copy-on-write in `tables_mut`). Identical stages read
        // identical memory — the cache is the point.
        Self {
            t: Arc::clone(&self.t),
            has_sense: self.has_sense,
            hermite: self.hermite,
            x_min: self.x_min,
            x_max: self.x_max,
            inv_step: self.inv_step,
            cell_step: self.cell_step,
        }
    }
}

impl Default for Curve {
    fn default() -> Self {
        Self::flat()
    }
}

/// Read access to a shaped transfer and its antiderivatives, as consumed
/// by `Adaa`. `f1`/`f2` must be exact antiderivatives of `f` (up to an
/// additive constant) or the difference quotients are meaningless.
pub trait AdaaShape {
    fn f(&self, x: f64) -> f64;
    fn f1(&self, x: f64) -> f64;
    fn f2(&self, x: f64) -> f64;
}

impl Curve {
    /// An identity-silent curve (f ≡ 0 over [−1, 1]). Placeholder until
    /// `rebuild`/`combine` is called. Allocates the table block (the ONLY
    /// allocation a Curve ever makes — construction time, never audio).
    pub fn flat() -> Self {
        Self {
            t: Arc::new(Tables {
                f: [0.0; CURVE_N],
                d: [0.0; CURVE_N],
                g1: [0.0; CURVE_N],
                g2: [0.0; CURVE_N],
                sense: [0.0; CURVE_N],
                cells: [[0.0; 4]; CURVE_N],
            }),
            has_sense: false,
            hermite: false,
            x_min: -1.0,
            x_max: 1.0,
            inv_step: (CURVE_N - 1) as f64 / 2.0,
            cell_step: 1.0 / ((CURVE_N - 1) as f64 / 2.0),
        }
    }

    /// Build from a source function. In-place, no allocation — safe on the
    /// audio thread if `source` is (the cost is CURVE_N evaluations plus
    /// two trapezoid passes). `ref_x` is where the signal rests (e.g. the
    /// quiescent bias): both antiderivatives are referenced to 0 there.
    pub fn rebuild(
        &mut self,
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        mut source: impl FnMut(f64) -> f64,
    ) {
        debug_assert!(x_max > x_min);
        self.x_min = x_min;
        self.x_max = x_max;
        let step = (x_max - x_min) / ((CURVE_N - 1) as f64);
        self.inv_step = 1.0 / step;
        self.cell_step = 1.0 / self.inv_step;
        let t = Arc::make_mut(&mut self.t);
        for k in 0..CURVE_N {
            t.f[k] = source(x_min + k as f64 * step);
        }
        self.has_sense = false;
        self.hermite = false;
        self.integrate(ref_x, step);
    }

    /// Build a cubic Hermite curve from a source that returns its value
    /// and slope, `(f(x), df/dx)` (module docs: O(h⁴), the antiderivatives
    /// exact integrals of the interpolant). In place, no allocation;
    /// CURVE_N source evaluations.
    pub fn rebuild_hermite(
        &mut self,
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        mut source: impl FnMut(f64) -> (f64, f64),
    ) {
        Self::rebuild_hermite_each([self], x_min, x_max, ref_x, |x| [source(x)]);
    }

    /// [`Curve::rebuild_hermite`] of `N` curves on one grid from one
    /// source, each curve's `(f(x), df/dx)` in its place: observables of
    /// one solved point (a stage's plate swing and its currents) cost
    /// that solve once a node, CURVE_N evaluations for them all.
    pub fn rebuild_hermite_each<const N: usize>(
        curves: [&mut Self; N],
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        mut source: impl FnMut(f64) -> [(f64, f64); N],
    ) {
        debug_assert!(x_max > x_min);
        let step = (x_max - x_min) / ((CURVE_N - 1) as f64);
        let mut curves = curves;
        {
            let mut tables = curves.each_mut().map(|c| Arc::make_mut(&mut c.t));
            for k in 0..CURVE_N {
                let at = source(x_min + k as f64 * step);
                for (t, (f, d)) in tables.iter_mut().zip(at) {
                    (t.f[k], t.d[k]) = (f, d);
                }
            }
        }
        for c in curves {
            c.x_min = x_min;
            c.x_max = x_max;
            c.inv_step = 1.0 / step;
            c.cell_step = 1.0 / c.inv_step;
            c.has_sense = false;
            c.hermite = true;
            c.integrate_hermite(ref_x, step);
        }
    }

    /// [`Curve::rebuild_hermite`] with a sense column (Catmull-Rom).
    pub fn rebuild_hermite_with_sense(
        &mut self,
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        source: impl FnMut(f64) -> (f64, f64),
        mut sense: impl FnMut(f64) -> f64,
    ) {
        self.rebuild_hermite(x_min, x_max, ref_x, source);
        let step = (x_max - x_min) / ((CURVE_N - 1) as f64);
        let t = Arc::make_mut(&mut self.t);
        for k in 0..CURVE_N {
            t.sense[k] = sense(x_min + k as f64 * step);
        }
        self.has_sense = true;
    }

    /// Whether this is a cubic Hermite curve (see the module docs).
    pub fn is_hermite(&self) -> bool {
        self.hermite
    }

    /// Like [`Curve::rebuild`], additionally tabulating a sense column
    /// (an observable of the same input) for modulation drivers.
    pub fn rebuild_with_sense(
        &mut self,
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        mut source: impl FnMut(f64) -> f64,
        mut sense: impl FnMut(f64) -> f64,
    ) {
        self.rebuild(x_min, x_max, ref_x, &mut source);
        let step = (x_max - x_min) / ((CURVE_N - 1) as f64);
        let t = Arc::make_mut(&mut self.t);
        for k in 0..CURVE_N {
            t.sense[k] = sense(x_min + k as f64 * step);
        }
        self.has_sense = true;
    }

    /// Sense column at `x` (constant-extrapolated); 0 if none tabulated.
    #[inline]
    pub fn sense_at(&self, x: f64) -> f64 {
        if !self.has_sense {
            return 0.0;
        }
        if x <= self.x_min {
            self.t.sense[0]
        } else if x >= self.x_max {
            self.t.sense[CURVE_N - 1]
        } else {
            interp(&self.t.sense, self.t_of(x))
        }
    }
    pub fn has_sense(&self) -> bool {
        self.has_sense
    }

    /// Rebuild as a weighted sum of basis curves: `f = Σ wᵢ·fᵢ`. Because
    /// integration is linear, the antiderivatives are re-integrated from
    /// the combined `f` (equivalently Σ wᵢ·g1ᵢ, but re-integrating keeps a
    /// single referencing path). All parts must share this curve's target
    /// domain; the first part supplies it.
    ///
    /// This is the "linear-in-parameter" tier: weight changes cost one
    /// combine, no source evaluations, no allocation.
    pub fn combine(&mut self, ref_x: f64, parts: &[(&Curve, f64)]) {
        let Some(&(first, _)) = parts.first() else {
            return;
        };
        self.x_min = first.x_min;
        self.x_max = first.x_max;
        let hermite = first.hermite;
        let step = (self.x_max - self.x_min) / ((CURVE_N - 1) as f64);
        self.inv_step = 1.0 / step;
        self.cell_step = 1.0 / self.inv_step;
        for k in 0..CURVE_N {
            let (mut acc, mut slope) = (0.0, 0.0);
            for &(c, w) in parts {
                debug_assert!(
                    c.x_min == self.x_min && c.x_max == self.x_max,
                    "combine: basis domains must match"
                );
                debug_assert!(c.hermite == hermite, "combine: basis kinds must match");
                acc += w * c.t.f[k];
                slope += w * c.t.d[k];
            }
            let t = Arc::make_mut(&mut self.t);
            t.f[k] = acc;
            t.d[k] = slope;
        }
        self.hermite = hermite;
        if hermite {
            self.integrate_hermite(ref_x, step);
        } else {
            self.integrate(ref_x, step);
        }
    }

    /// The exact integrals of the Hermite interpolant into `g1` and `g2`
    /// at the nodes, each referenced to 0 at `ref_x`.
    fn integrate_hermite(&mut self, ref_x: f64, step: f64) {
        let h = self.cell_step;
        let t = Arc::make_mut(&mut self.t);
        // The readers' cells first: `g1_at` and `g2_at` below read them.
        for k in 0..CURVE_N - 1 {
            t.cells[k] = cell(&t.f, &t.d, k, h);
        }
        t.g1[0] = 0.0;
        for k in 0..CURVE_N - 1 {
            let a = cell(&t.f, &t.d, k, step);
            t.g1[k + 1] = t.g1[k] + step * (a[0] + a[1] / 2.0 + a[2] / 3.0 + a[3] / 4.0);
        }
        let off1 = self.g1_at(ref_x);
        let t = Arc::make_mut(&mut self.t);
        for v in t.g1.iter_mut() {
            *v -= off1;
        }
        t.g2[0] = 0.0;
        for k in 0..CURVE_N - 1 {
            let a = cell(&t.f, &t.d, k, step);
            t.g2[k + 1] = t.g2[k]
                + step * t.g1[k]
                + step * step * (a[0] / 2.0 + a[1] / 6.0 + a[2] / 12.0 + a[3] / 20.0);
        }
        let off2 = self.g2_at(ref_x);
        let t = Arc::make_mut(&mut self.t);
        for v in t.g2.iter_mut() {
            *v -= off2;
        }
    }

    /// The Hermite cell holding domain point `x` (in range): its index
    /// and local coordinate s ∈ [0, 1].
    #[inline]
    fn hermite_cell(&self, x: f64) -> (usize, f64) {
        let t = self.t_of(x);
        // The cell's index as a float first: `t − whole` is then ready
        // without the index's trip to an integer and back (`whole` is
        // the index exactly, so `s` is the value `t − i as f64` was).
        let whole = t.floor().min((CURVE_N - 2) as f64);
        (whole as usize, t - whole)
    }

    /// Trapezoid-integrate `f` into `g1`, `g1` into `g2`, then reference
    /// both to 0 at `ref_x`.
    fn integrate(&mut self, ref_x: f64, step: f64) {
        let t_ref = self.t_of(ref_x);
        let t = Arc::make_mut(&mut self.t);
        for k in 0..CURVE_N {
            t.cells[k] = catmull_cell(&t.f, k);
        }
        t.g1[0] = 0.0;
        for k in 1..CURVE_N {
            t.g1[k] = t.g1[k - 1] + 0.5 * (t.f[k] + t.f[k - 1]) * step;
        }
        let off1 = interp(&t.g1, t_ref);
        for v in t.g1.iter_mut() {
            *v -= off1;
        }
        t.g2[0] = 0.0;
        for k in 1..CURVE_N {
            t.g2[k] = t.g2[k - 1] + 0.5 * (t.g1[k] + t.g1[k - 1]) * step;
        }
        let off2 = interp(&t.g2, t_ref);
        for v in t.g2.iter_mut() {
            *v -= off2;
        }
    }

    pub fn domain(&self) -> (f64, f64) {
        (self.x_min, self.x_max)
    }

    /// Grid coordinate (fractional index) of a domain point, clamped.
    #[inline]
    fn t_of(&self, x: f64) -> f64 {
        ((x - self.x_min) * self.inv_step).clamp(0.0, (CURVE_N - 1) as f64)
    }

    /// The Catmull-Rom cell holding domain point `x` (in range) and
    /// the position in it, `frac ∈ [0, 1)`.
    #[inline]
    fn catmull(&self, x: f64) -> ([f64; 4], f64) {
        let t = self.t_of(x);
        // As in `hermite_cell`: the index as a float, exactly.
        let whole = t.floor();
        (self.t.cells[(whole as usize).min(CURVE_N - 1)], t - whole)
    }

    /// Transfer at `x`, constant-extrapolated past the domain.
    #[inline]
    pub fn f_at(&self, x: f64) -> f64 {
        if x <= self.x_min {
            self.t.f[0]
        } else if x >= self.x_max {
            self.t.f[CURVE_N - 1]
        } else if self.hermite {
            let (i, s) = self.hermite_cell(x);
            let a = self.t.cells[i];
            a[0] + s * (a[1] + s * (a[2] + s * a[3]))
        } else {
            let (c, frac) = self.catmull(x);
            let f2 = frac * frac;
            let f3 = f2 * frac;
            0.5 * (c[0] + c[1] * frac + c[2] * f2 + c[3] * f3)
        }
    }

    /// Transfer AND its derivative at `x`, from one table fetch: the
    /// slope is the ANALYTIC derivative of the same Catmull-Rom
    /// segment `f_at` evaluates — the true df/dx of the interpolated
    /// curve (a finite difference approximates this with three full
    /// evaluations and an H of its own; Newton solvers were paying
    /// 3× for a worse answer — 22% of a diode-clipper chain's block
    /// cost, sampled). Outside the domain the value is constant and
    /// the slope is 0.
    #[inline]
    pub fn f_and_slope_at(&self, x: f64) -> (f64, f64) {
        if x <= self.x_min {
            (self.t.f[0], 0.0)
        } else if x >= self.x_max {
            (self.t.f[CURVE_N - 1], 0.0)
        } else if self.hermite {
            let (i, s) = self.hermite_cell(x);
            let a = self.t.cells[i];
            (
                a[0] + s * (a[1] + s * (a[2] + s * a[3])),
                (a[1] + s * (2.0 * a[2] + s * 3.0 * a[3])) * self.inv_step,
            )
        } else {
            let (c, frac) = self.catmull(x);
            let f2 = frac * frac;
            let value = 0.5 * (c[0] + c[1] * frac + c[2] * f2 + c[3] * f2 * frac);
            let slope = 0.5 * (c[1] + 2.0 * c[2] * frac + 3.0 * c[3] * f2);
            (value, slope * self.inv_step)
        }
    }

    /// First antiderivative, linearly extrapolated (since `f` is constant
    /// past the edges).
    #[inline]
    pub fn g1_at(&self, x: f64) -> f64 {
        if x < self.x_min {
            self.t.g1[0] + self.t.f[0] * (x - self.x_min)
        } else if x > self.x_max {
            self.t.g1[CURVE_N - 1] + self.t.f[CURVE_N - 1] * (x - self.x_max)
        } else if self.hermite {
            let (i, s) = self.hermite_cell(x);
            let h = self.cell_step;
            let a = self.t.cells[i];
            self.t.g1[i] + h * s * (a[0] + s * (a[1] / 2.0 + s * (a[2] / 3.0 + s * a[3] / 4.0)))
        } else {
            interp(&self.t.g1, self.t_of(x))
        }
    }

    /// Second antiderivative, quadratically extrapolated.
    #[inline]
    pub fn g2_at(&self, x: f64) -> f64 {
        if x < self.x_min {
            let d = x - self.x_min;
            self.t.g2[0] + self.t.g1[0] * d + 0.5 * self.t.f[0] * d * d
        } else if x > self.x_max {
            let d = x - self.x_max;
            self.t.g2[CURVE_N - 1]
                + self.t.g1[CURVE_N - 1] * d
                + 0.5 * self.t.f[CURVE_N - 1] * d * d
        } else if self.hermite {
            let (i, s) = self.hermite_cell(x);
            let h = self.cell_step;
            let a = self.t.cells[i];
            self.t.g2[i]
                + h * self.t.g1[i] * s
                + h * h
                    * s
                    * s
                    * (a[0] / 2.0 + s * (a[1] / 6.0 + s * (a[2] / 12.0 + s * a[3] / 20.0)))
        } else {
            interp(&self.t.g2, self.t_of(x))
        }
    }

    /// View the curve through an affine frame: the shaped transfer is
    /// `F(x) = out_scale · f(offset + in_scale·x)`. The scaling factors
    /// out of the integrals exactly:
    /// `F1(x) = (out_scale/in_scale)·g1(offset + in_scale·x)` and
    /// `F2(x) = (out_scale/in_scale²)·g2(…)`, so ADAA works at any frame
    /// without touching the tables.
    #[inline]
    pub fn framed(&self, offset: f64, in_scale: f64, out_scale: f64) -> Framed<'_> {
        debug_assert!(in_scale != 0.0);
        Framed {
            curve: self,
            offset,
            in_scale,
            out_scale,
        }
    }
}

/// Cell `i` of a Hermite curve as a cubic in s ∈ [0, 1],
/// `f(s) = a0 + a1·s + a2·s² + a3·s³`, from its end values and slopes
/// (slopes per unit x, scaled by the step `h`).
#[inline]
fn cell(f: &[f64; CURVE_N], d: &[f64; CURVE_N], i: usize, h: f64) -> [f64; 4] {
    let (f0, f1) = (f[i], f[i + 1]);
    let (d0, d1) = (d[i] * h, d[i + 1] * h);
    [
        f0,
        d0,
        3.0 * (f1 - f0) - 2.0 * d0 - d1,
        2.0 * (f0 - f1) + d0 + d1,
    ]
}

/// Catmull-Rom (cubic) interpolation at fractional index `t` (in range).
/// Edge control points are clamped.
#[inline]
fn interp(table: &[f64; CURVE_N], t: f64) -> f64 {
    let i = (t as usize).min(CURVE_N - 1);
    let frac = t - i as f64;
    let p0 = table[i.saturating_sub(1)];
    let p1 = table[i];
    let p2 = table[(i + 1).min(CURVE_N - 1)];
    let p3 = table[(i + 2).min(CURVE_N - 1)];
    let f2 = frac * frac;
    let f3 = f2 * frac;
    0.5 * (2.0 * p1
        + (-p0 + p2) * frac
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * f2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * f3)
}

/// Cell `i` of a Catmull-Rom table as the readers evaluate it: twice
/// the node and the three coefficients of [`interp`]'s cubic, edge
/// control points clamped.
#[inline]
fn catmull_cell(table: &[f64; CURVE_N], i: usize) -> [f64; 4] {
    let p0 = table[i.saturating_sub(1)];
    let p1 = table[i];
    let p2 = table[(i + 1).min(CURVE_N - 1)];
    let p3 = table[(i + 2).min(CURVE_N - 1)];
    [
        2.0 * p1,
        -p0 + p2,
        2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3,
        -p0 + 3.0 * p1 - 3.0 * p2 + p3,
    ]
}

/// A `Curve` seen through an affine frame — the object `Adaa` evaluates.
/// Cheap to construct per sample; holds no state.
#[derive(Clone, Copy)]
pub struct Framed<'a> {
    curve: &'a Curve,
    offset: f64,
    in_scale: f64,
    out_scale: f64,
}

impl AdaaShape for Framed<'_> {
    #[inline]
    fn f(&self, x: f64) -> f64 {
        self.out_scale * self.curve.f_at(self.offset + self.in_scale * x)
    }
    #[inline]
    fn f1(&self, x: f64) -> f64 {
        (self.out_scale / self.in_scale) * self.curve.g1_at(self.offset + self.in_scale * x)
    }
    #[inline]
    fn f2(&self, x: f64) -> f64 {
        (self.out_scale / (self.in_scale * self.in_scale))
            * self.curve.g2_at(self.offset + self.in_scale * x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Analytic reference: f = tanh has closed-form antiderivatives
    /// g1 = ln(cosh x), g2 = ∫ln(cosh) (checked by differentiating), so
    /// the table can be validated against ground truth, not just against
    /// itself.
    fn tanh_curve() -> Curve {
        let mut c = Curve::flat();
        c.rebuild(-8.0, 8.0, 0.0, |x| x.tanh());
        c
    }

    /// Curves built together on one grid are the curves built one at a
    /// time, every table and frame field the same bits, and their source
    /// ran once a node.
    #[test]
    fn curves_built_together_are_the_curves_built_apart() {
        let sources: [fn(f64) -> (f64, f64); 3] = [
            |x| (x.tanh(), 1.0 - x.tanh().powi(2)),
            |x| ((0.7 * x).exp() - 1.3, 0.7 * (0.7 * x).exp()),
            |x| (x * x * x - 0.2 * x, 3.0 * x * x - 0.2),
        ];
        let (lo, hi, at) = (-3.7, 5.1, 0.4);
        let apart = sources.map(|f| {
            let mut c = Curve::flat();
            c.rebuild_hermite(lo, hi, at, f);
            c
        });
        let mut together = [Curve::flat(), Curve::flat(), Curve::flat()];
        let mut calls = 0;
        Curve::rebuild_hermite_each(together.each_mut(), lo, hi, at, |x| {
            calls += 1;
            sources.map(|f| f(x))
        });
        assert_eq!(calls, CURVE_N);
        let bits = |c: &Curve| {
            let columns = [&c.t.f, &c.t.d, &c.t.g1, &c.t.g2];
            let frame = [c.x_min, c.x_max, c.inv_step, c.cell_step];
            let table: Vec<u64> = columns
                .iter()
                .flat_map(|col| col.iter())
                .chain(&frame)
                .map(|v| v.to_bits())
                .collect();
            (table, c.hermite, c.has_sense)
        };
        for (a, b) in apart.iter().zip(&together) {
            assert!(bits(a) == bits(b));
        }
    }

    /// Catmull-Rom value and derivative w.r.t. `t` from one 4-point
    /// fetch, as `f_and_slope_at` computed them at every read before the
    /// cells were tabulated.
    fn interp_with_slope(table: &[f64; CURVE_N], t: f64) -> (f64, f64) {
        let i = (t as usize).min(CURVE_N - 1);
        let frac = t - i as f64;
        let p0 = table[i.saturating_sub(1)];
        let p1 = table[i];
        let p2 = table[(i + 1).min(CURVE_N - 1)];
        let p3 = table[(i + 2).min(CURVE_N - 1)];
        let c1 = -p0 + p2;
        let c2 = 2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3;
        let c3 = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
        let f2 = frac * frac;
        let value = 0.5 * (2.0 * p1 + c1 * frac + c2 * f2 + c3 * f2 * frac);
        let slope = 0.5 * (c1 + 2.0 * c2 * frac + 3.0 * c3 * f2);
        (value, slope)
    }

    /// Points across a curve's domain: a dense off-grid sweep, every
    /// node and its neighbours either side, and the domain's ends.
    fn sweep(c: &Curve) -> Vec<f64> {
        let (lo, hi) = c.domain();
        let step = (hi - lo) / (CURVE_N - 1) as f64;
        let mut xs: Vec<f64> = (0..400_000)
            .map(|i| lo + (hi - lo) * (i as f64 + 0.371) / 400_000.0)
            .collect();
        for k in 0..CURVE_N {
            let node = lo + k as f64 * step;
            for ulps in -2i64..=2 {
                xs.push(f64::from_bits((node.to_bits() as i64 + ulps) as u64));
            }
        }
        xs.extend([lo, hi, lo - 1.0, hi + 1.0, 0.0, -0.0]);
        xs
    }

    /// A read through the tabulated cells is the read that worked the
    /// cell out from the nodes each time, to the bit: Catmull-Rom.
    #[test]
    fn catmull_reads_are_the_per_read_cubics_to_the_bit() {
        let mut diode = Curve::flat();
        diode.rebuild(-8.0, 8.0, 0.0, |u: f64| {
            let t = u / 0.5;
            t.signum() * (t.abs().powf(2.0) / (1.0 + t.abs())) + 0.05 * u
        });
        for c in [tanh_curve(), diode] {
            assert!(!c.is_hermite());
            for x in sweep(&c) {
                if x <= c.x_min || x >= c.x_max {
                    continue;
                }
                let t = c.t_of(x);
                let (value, slope) = interp_with_slope(&c.t.f, t);
                let (f, df) = c.f_and_slope_at(x);
                assert_eq!(f.to_bits(), value.to_bits(), "value at {x}");
                assert_eq!(df.to_bits(), (slope * c.inv_step).to_bits(), "slope at {x}");
                assert_eq!(c.f_at(x).to_bits(), interp(&c.t.f, t).to_bits(), "f_at {x}");
            }
        }
    }

    /// The same for a Hermite curve: value, slope and both
    /// antiderivatives against the cell worked out at the read.
    #[test]
    fn hermite_reads_are_the_per_read_cubics_to_the_bit() {
        let mut c = Curve::flat();
        c.rebuild_hermite(-8.0, 8.0, 0.3, |x| (x.tanh(), 1.0 - x.tanh().powi(2)));
        let mut half = Curve::flat();
        half.combine(0.3, &[(&c, 0.5), (&c, -0.125)]);
        for c in [c, half] {
            assert!(c.is_hermite());
            for x in sweep(&c) {
                if x <= c.x_min || x >= c.x_max {
                    continue;
                }
                let t = c.t_of(x);
                let i = (t as usize).min(CURVE_N - 2);
                let s = t - i as f64;
                let h = c.cell_step;
                let a = cell(&c.t.f, &c.t.d, i, h);
                let value = a[0] + s * (a[1] + s * (a[2] + s * a[3]));
                let slope = (a[1] + s * (2.0 * a[2] + s * 3.0 * a[3])) * c.inv_step;
                let g1 = c.t.g1[i]
                    + h * s * (a[0] + s * (a[1] / 2.0 + s * (a[2] / 3.0 + s * a[3] / 4.0)));
                let g2 = c.t.g2[i]
                    + h * c.t.g1[i] * s
                    + h * h
                        * s
                        * s
                        * (a[0] / 2.0 + s * (a[1] / 6.0 + s * (a[2] / 12.0 + s * a[3] / 20.0)));
                assert_eq!(c.f_at(x).to_bits(), value.to_bits(), "f_at {x}");
                let (f, df) = c.f_and_slope_at(x);
                assert_eq!(f.to_bits(), value.to_bits(), "value at {x}");
                assert_eq!(df.to_bits(), slope.to_bits(), "slope at {x}");
                assert_eq!(c.g1_at(x).to_bits(), g1.to_bits(), "g1 at {x}");
                assert_eq!(c.g2_at(x).to_bits(), g2.to_bits(), "g2 at {x}");
            }
        }
    }

    #[test]
    fn table_matches_source_function() {
        let c = tanh_curve();
        // Off-grid points (the interpolation, not the samples).
        // Catmull-Rom is O(h³)-accurate, h = 16/1023: bound ~1e-7 for a
        // curve this smooth (measured worst ≈ 5e-8).
        for i in 0..1000 {
            let x = -7.9 + 15.8 * (i as f64 + 0.371) / 1000.0;
            let err = (c.f_at(x) - x.tanh()).abs();
            assert!(err < 2e-7, "interp error {err:.2e} at x={x}");
        }
    }

    #[test]
    fn g1_matches_analytic_antiderivative() {
        // g1 referenced to 0 at ref_x=0; ln(cosh 0)=0, so they must agree
        // directly. Trapezoid over 1024 points: error O(step²) ≈ 6e-5 —
        // assert well under the level that matters for ADAA operands.
        let c = tanh_curve();
        for &x in &[-6.0f64, -2.5, -0.3, 0.0, 0.4, 1.7, 5.0] {
            let exact = x.cosh().ln();
            let err = (c.g1_at(x) - exact).abs();
            assert!(
                err < 5e-5,
                "g1 error {err:.2e} at x={x} ({} vs {exact})",
                c.g1_at(x)
            );
        }
    }

    #[test]
    fn antiderivatives_are_consistent() {
        // d/dx g1 ≈ f and d/dx g2 ≈ g1 by central differences — the
        // tables really are successive antiderivatives.
        // Tolerance: the ~1e-7 interpolation error is amplified by the
        // 1/(2h) = 500 of the central difference, plus O(h²) truncation —
        // budget ~1e-4.
        let c = tanh_curve();
        let h = 1e-3;
        for &x in &[-5.0, -1.2, 0.1, 0.9, 3.3] {
            let df1 = (c.g1_at(x + h) - c.g1_at(x - h)) / (2.0 * h);
            assert!((df1 - c.f_at(x)).abs() < 1e-4, "dg1 != f at {x}");
            let df2 = (c.g2_at(x + h) - c.g2_at(x - h)) / (2.0 * h);
            assert!((df2 - c.g1_at(x)).abs() < 1e-4, "dg2 != g1 at {x}");
        }
    }

    #[test]
    fn extrapolation_is_continuous_and_correct() {
        // Value and first derivative must be continuous across the table
        // edge, and the extrapolated antiderivatives must keep integrating
        // the constant edge value (linear g1, quadratic g2).
        let c = tanh_curve();
        let (lo, hi) = c.domain();
        let eps = 1e-9;
        for &(a, b) in &[(lo - eps, lo + eps), (hi - eps, hi + eps)] {
            assert!((c.f_at(a) - c.f_at(b)).abs() < 1e-6);
            assert!((c.g1_at(a) - c.g1_at(b)).abs() < 1e-6);
            assert!((c.g2_at(a) - c.g2_at(b)).abs() < 1e-6);
        }
        // 3 units past the edge: g1 must have advanced by 3·f_edge.
        let f_hi = c.f_at(hi);
        assert!((c.g1_at(hi + 3.0) - (c.g1_at(hi) + 3.0 * f_hi)).abs() < 1e-9);
        // and g2 by g1_edge·3 + f_edge·9/2.
        let expect = c.g2_at(hi) + c.g1_at(hi) * 3.0 + 0.5 * f_hi * 9.0;
        assert!((c.g2_at(hi + 3.0) - expect).abs() < 1e-9);
    }

    #[test]
    fn combine_is_exactly_linear() {
        // Σ wᵢ·basisᵢ combined must equal a direct rebuild of the weighted
        // sum — including the antiderivatives (integration is linear).
        let mut b1 = Curve::flat();
        b1.rebuild(-4.0, 4.0, 0.0, |x| x.tanh());
        let mut b2 = Curve::flat();
        b2.rebuild(-4.0, 4.0, 0.0, |x| (2.0 * x.tanh().powi(2)) - 1.0);

        let mut combined = Curve::flat();
        combined.combine(0.0, &[(&b1, 0.7), (&b2, 0.25)]);

        let mut direct = Curve::flat();
        direct.rebuild(-4.0, 4.0, 0.0, |x| {
            0.7 * x.tanh() + 0.25 * ((2.0 * x.tanh().powi(2)) - 1.0)
        });

        for i in 0..200 {
            let x = -3.9 + 7.8 * i as f64 / 199.0;
            assert!((combined.f_at(x) - direct.f_at(x)).abs() < 1e-12);
            assert!((combined.g1_at(x) - direct.g1_at(x)).abs() < 1e-9);
            assert!((combined.g2_at(x) - direct.g2_at(x)).abs() < 1e-9);
        }
    }

    #[test]
    fn framed_scaling_factors_out_of_integrals() {
        // F(x) = A·f(c + B·x) ⇒ F1 = (A/B)·g1(c+Bx), F2 = (A/B²)·g2(…).
        // Verify by differentiating the framed antiderivatives numerically.
        let c = tanh_curve();
        let fr = c.framed(-0.4, 2.5, 1.7);
        let h = 1e-4;
        for &x in &[-1.0, -0.2, 0.3, 1.1] {
            let df1 = (fr.f1(x + h) - fr.f1(x - h)) / (2.0 * h);
            assert!((df1 - fr.f(x)).abs() < 1e-4, "framed dF1 != F at {x}");
            let df2 = (fr.f2(x + h) - fr.f2(x - h)) / (2.0 * h);
            assert!((df2 - fr.f1(x)).abs() < 1e-4, "framed dF2 != F1 at {x}");
        }
    }

    /// The Hermite curve on tanh with its exact slope: O(h⁴) (measured
    /// worst 1.3e-10 at h = 16/1023; Catmull-Rom's bound above is 2e-7),
    /// its antiderivatives the analytic ones to the same order, and exact
    /// integrals of the interpolant (central differences of `g1`, `g2`
    /// read `f`, `g1` to the difference's own truncation).
    #[test]
    fn hermite_matches_the_source_and_its_antiderivatives() {
        let mut c = Curve::flat();
        c.rebuild_hermite(-8.0, 8.0, 0.0, |x| (x.tanh(), 1.0 - x.tanh().powi(2)));
        assert!(c.is_hermite());
        let mut worst = 0.0f64;
        for i in 0..1000 {
            let x = -7.9 + 15.8 * (i as f64 + 0.371) / 1000.0;
            worst = worst.max((c.f_at(x) - x.tanh()).abs());
            let (f, slope) = c.f_and_slope_at(x);
            assert_eq!(f, c.f_at(x));
            assert!(
                (slope - (1.0 - x.tanh().powi(2))).abs() < 1e-6,
                "slope at {x}"
            );
        }
        assert!(worst < 1e-9, "interp error {worst:.2e}");
        for &x in &[-6.0f64, -2.5, -0.3, 0.0, 0.4, 1.7, 5.0] {
            assert!((c.g1_at(x) - x.cosh().ln()).abs() < 1e-9, "g1 at {x}");
        }
        let h = 1e-4;
        for &x in &[-5.0, -1.2, 0.1, 0.9, 3.3] {
            let df1 = (c.g1_at(x + h) - c.g1_at(x - h)) / (2.0 * h);
            assert!((df1 - c.f_at(x)).abs() < 1e-8, "dg1 != f at {x}");
            let df2 = (c.g2_at(x + h) - c.g2_at(x - h)) / (2.0 * h);
            assert!((df2 - c.g1_at(x)).abs() < 1e-8, "dg2 != g1 at {x}");
        }
        assert!(c.g1_at(0.0).abs() < 1e-12 && c.g2_at(0.0).abs() < 1e-12);
        // Across the edges the extrapolation continues the tables.
        let (lo, hi) = c.domain();
        for &(a, b) in &[(lo - 1e-9, lo + 1e-9), (hi - 1e-9, hi + 1e-9)] {
            assert!((c.g1_at(a) - c.g1_at(b)).abs() < 1e-6);
            assert!((c.g2_at(a) - c.g2_at(b)).abs() < 1e-6);
        }
        // Combining Hermite bases is exact, slopes included.
        let mut b2 = Curve::flat();
        b2.rebuild_hermite(-8.0, 8.0, 0.0, |x| (x * x, 2.0 * x));
        let mut sum = Curve::flat();
        sum.combine(0.0, &[(&c, 0.5), (&b2, 0.25)]);
        assert!(sum.is_hermite());
        for &x in &[-3.3, 0.2, 4.1] {
            assert!((sum.f_at(x) - (0.5 * x.tanh() + 0.25 * x * x)).abs() < 1e-9);
            assert!((sum.g1_at(x) - (0.5 * c.g1_at(x) + 0.25 * b2.g1_at(x))).abs() < 1e-9);
        }
    }

    #[test]
    fn reference_point_zeroes_antiderivatives() {
        let mut c = Curve::flat();
        c.rebuild(-8.0, 8.0, 1.3, |x| x.tanh());
        assert!(c.g1_at(1.3).abs() < 1e-9);
        assert!(c.g2_at(1.3).abs() < 1e-9);
    }
}

// CurveStage — the tabulated shape fitted with the node
// conventions (rate contract, ADAA ordering, Frame modulation
// surface). Raw math above; the Stage node below (one concept).
use crate::behavioral::adaa::{Adaa, AdaaOrder};
use crate::kernel::node::{Stage, Tail};

/// The affine frame a modulator writes: input offset (operating point),
/// input scale (drive) and output scale (gain) on a [`CurveStage`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub bias: f32,
    pub drive: f32,
    pub gain: f32,
}

impl Frame {
    pub const NEUTRAL: Frame = Frame {
        bias: 0.0,
        drive: 1.0,
        gain: 1.0,
    };
}

/// A tabulated memoryless nonlinearity with ADAA, whose affine frame is
/// modulation-safe by construction: writers touch `pending` at any time;
/// `tick` commits it BETWEEN difference quotients (the ordering ADAA
/// requires), so no caller can move the curve mid-evaluation.
///
/// # Models
///
/// Any memoryless transfer `y = gain · f(bias + drive · x)` the caller
/// tabulates, with no hardware claim of its own: the claim is the
/// shape's (see [`shapes`](crate::behavioral::shapes)).
///
/// # Derivation
///
/// A Catmull-Rom table of `f` with trapezoid antiderivatives, run
/// through first-order antiderivative anti-aliasing (Parker, Zavalishin
/// and Le Bivic, DAFx 2016; the table form after Gabrielli and
/// Squartini, DAFx 2025).
///
/// # Verified
///
/// `crates/stave-dsp/src/behavioral/curve.rs::table_matches_source_function`
/// (interpolation within 2e-7 of `tanh`),
/// `crates/stave-dsp/src/behavioral/curve.rs::g1_matches_analytic_antiderivative`
/// (within 5e-5 of `ln cosh`) and
/// `crates/stave-dsp/src/behavioral/adaa.rs::adaa_reduces_aliasing_on_a_hard_driven_tone`
/// (the folded 9th harmonic of a 5 kHz tone into `tanh(6x)` more than
/// 6 dB below direct evaluation);
/// `crates/stave-dsp/tests/aliasing_budgets.rs::nonlinear_stages_hold_their_alias_budgets`
/// (DSP.md R5): `tanh(6x)` with first-order ADAA at the host rate, a
/// stepped tone's inharmonic energy below 20 kHz under −28 dB at
/// 44.1 kHz (measured −30.4) and −26 at 48 (−28.0); second order
/// under −30 at both (−32.1, −32.9).
///
/// # Cost
///
/// No datasheet line of its own yet (DSP.md P1); its parts are
/// `"Adaa(1) over Curve"`.
///
/// # Aliasing
///
/// First-order ADAA (on by default; [`set_adaa`](Self::set_adaa)
/// turns it off), which adds half a sample of group delay. Hard shapes
/// still want an oversampled region on top.
///
/// # Valid ranges
///
/// Any shape finite on its table domain; past the domain `f` holds its
/// edge value. `drive` is floored at 1e-6. Any sample rate.
#[derive(Clone)]
pub struct CurveStage {
    curve: Curve,
    adaa: Adaa,
    adaa_on: bool,
    frame: Frame,
    pending: Frame,
    last_x: f32,
}

impl CurveStage {
    /// Tabulate a shape over `[x_min, x_max]` (antiderivatives referenced
    /// at `ref_x`). Compose anything from `shapes` first — one table.
    pub fn from_fn(x_min: f64, x_max: f64, ref_x: f64, source: impl FnMut(f64) -> f64) -> Self {
        let mut curve = Curve::flat();
        curve.rebuild(x_min, x_max, ref_x, source);
        Self {
            curve,
            adaa: Adaa::new(AdaaOrder::First),
            adaa_on: true,
            frame: Frame::NEUTRAL,
            pending: Frame::NEUTRAL,
            last_x: 0.0,
        }
    }

    /// Tabulate with a sense column (a physical observable).
    pub fn from_fn_with_sense(
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        source: impl FnMut(f64) -> f64,
        sense: impl FnMut(f64) -> f64,
    ) -> Self {
        let mut cs = Self::from_fn(x_min, x_max, ref_x, |_| 0.0);
        cs.curve
            .rebuild_with_sense(x_min, x_max, ref_x, source, sense);
        cs
    }

    /// Tabulate a shape that gives its own slope, `(f(x), df/dx)`, as a
    /// cubic Hermite curve (see [`Curve::rebuild_hermite`]), with a
    /// sense column.
    pub fn from_hermite_with_sense(
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        source: impl FnMut(f64) -> (f64, f64),
        sense: impl FnMut(f64) -> f64,
    ) -> Self {
        let mut cs = Self::from_fn(x_min, x_max, ref_x, |_| 0.0);
        cs.curve
            .rebuild_hermite_with_sense(x_min, x_max, ref_x, source, sense);
        cs
    }

    /// Rebuild the shape in place (block rate; no allocation).
    pub fn rebuild(&mut self, x_min: f64, x_max: f64, ref_x: f64, source: impl FnMut(f64) -> f64) {
        self.curve.rebuild(x_min, x_max, ref_x, source);
    }

    /// Rebuild shape + sense column in place (block rate; no allocation).
    pub fn rebuild_with_sense(
        &mut self,
        x_min: f64,
        x_max: f64,
        ref_x: f64,
        source: impl FnMut(f64) -> f64,
        sense: impl FnMut(f64) -> f64,
    ) {
        self.curve
            .rebuild_with_sense(x_min, x_max, ref_x, source, sense);
    }

    /// Sense value at the LAST processed input, mapped through the
    /// committed frame — a physics detector for the ModMatrix (e.g. grid
    /// conduction driving blocking bias).
    #[inline]
    pub fn sense_tap(&self) -> f32 {
        self.curve
            .sense_at(self.frame.bias as f64 + self.frame.drive as f64 * self.last_x as f64)
            as f32
    }

    /// Modulation surface: written whenever, applied at the next tick.
    pub fn set_pending(&mut self, f: Frame) {
        self.pending = f;
    }
    pub fn pending_mut(&mut self) -> &mut Frame {
        &mut self.pending
    }
    pub fn set_adaa(&mut self, on: bool) {
        self.adaa_on = on;
    }
    pub fn curve(&self) -> &Curve {
        &self.curve
    }
}

impl Stage for CurveStage {
    fn prepare(&mut self, _sample_rate: f32) {
        self.reset();
    }
    fn reset(&mut self) {
        self.adaa.reset();
        self.frame = self.pending;
    }
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        // Commit the frame between difference quotients.
        self.frame = self.pending;
        let framed = self.curve.framed(
            self.frame.bias as f64,
            (self.frame.drive as f64).max(1e-6),
            self.frame.gain as f64,
        );
        self.last_x = x;
        let x0 = x as f64;
        let y = if self.adaa_on {
            self.adaa.tick(&framed, x0)
        } else {
            self.adaa.push(x0);
            use crate::behavioral::curve::AdaaShape;
            framed.f(x0)
        };
        y as f32
    }
    /// The inputs the antialiasing holds; none with it off.
    fn tail(&self) -> Tail {
        if self.adaa_on {
            self.adaa.tail()
        } else {
            Tail::None
        }
    }
}
