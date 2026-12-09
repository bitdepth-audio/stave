use super::*;

/// The diode preset's conduction law, written out (the stage tabulates it).
fn conduction(u: f64, th: f64, h: f64) -> f64 {
    let t = u / th;
    t.signum() * (t.abs().powf(h) / (1.0 + t.abs().powf(h - 1.0))) + 0.05 * u
}

#[test]
fn series_stage_matches_backward_euler_and_the_ode() {
    // τ·dv/dt = i(x − v), output x − v, on a driven 200 Hz sine at 48 kHz.
    // Against (1) backward Euler on the analytic law, each step solved
    // by bisection to 1e-13: the tabulated curve and the capped Newton
    // add at most 1e-4; (2) the continuous ODE (RK4 at 64 substeps per
    // sample, input linearly interpolated): backward Euler's own error
    // at k = dt/τ ≈ 0.02 stays under 0.03 of full scale.
    let (fs, th, h, tau_ms) = (48_000.0f64, 0.5, 4.0, 1.0);
    let config = RcClipperConfig {
        tau_ms: tau_ms as f32,
        threshold: th as f32,
        hardness: h as f32,
    };
    let mut rc = NonlinearRc::diode_clipper(&config);
    rc.prepare(fs as f32);
    let k = 1.0 / (tau_ms * 1e-3 * fs);
    let (mut v_be, mut v_ode) = (0.0f64, 0.0f64);
    let (mut worst_be, mut worst_ode) = (0.0f64, 0.0f64);
    let x_at = |n: f64| 2.0 * (core::f64::consts::TAU * 200.0 * n / fs).sin();
    for n in 0..4_800 {
        let x = x_at(n as f64) as f32 as f64;
        let y = f64::from(rc.tick(x as f32));

        // Backward Euler: v − v0 − k·i(x − v) = 0, increasing in v.
        let v0 = v_be;
        let (mut lo, mut hi) = (v0 - 10.0, v0 + 10.0);
        while hi - lo > 1e-13 {
            let mid = 0.5 * (lo + hi);
            if mid - v0 - k * conduction(x - mid, th, h) > 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        v_be = 0.5 * (lo + hi);
        worst_be = worst_be.max((y - (x - v_be)).abs());

        // The ODE from the previous sample to this one.
        let sub = 64;
        let dt = 1.0 / (tau_ms * 1e-3 * fs * sub as f64);
        let dv = |v: f64, s: f64| conduction(x_at(n as f64 - 1.0 + s) - v, th, h);
        for j in 0..sub {
            let s = j as f64 / sub as f64;
            let ds = 1.0 / sub as f64;
            let k1 = dv(v_ode, s);
            let k2 = dv(v_ode + 0.5 * dt * k1, s + 0.5 * ds);
            let k3 = dv(v_ode + 0.5 * dt * k2, s + 0.5 * ds);
            let k4 = dv(v_ode + dt * k3, s + ds);
            v_ode += dt / 6.0 * (k1 + 2.0 * k2 + 2.0 * k3 + k4);
        }
        worst_ode = worst_ode.max((y - (x - v_ode)).abs());
    }
    assert!(worst_be < 1e-4, "vs backward Euler: {worst_be:.2e}");
    assert!(worst_ode < 0.03, "vs the ODE: {worst_ode:.3}");
}

/// The series solve stops after two Newton steps where the second shows
/// it has settled. Against the full solve (every step to 1e-7), over
/// sines at 220 Hz and 3 kHz and noise from −40 to +12 dBFS, the output
/// stays within −130 dB of the signal's RMS (measured worst −136.5 dB,
/// at the bench's setting), at the bench's and the plugins' settings and
/// at stiff ones, where the solve iterates on; and at the soft settings
/// two steps are all it takes.
#[test]
fn two_steps_stay_within_the_bound_of_the_full_solve() {
    const LIMIT_DB: f64 = -130.0;
    let fs = 48_000.0f32;
    // (τ ms, threshold, hardness, two steps suffice everywhere)
    for (tau_ms, threshold, hardness, soft) in [
        (0.35f32, 0.5f32, 2.0f32, true),
        (4.0, 0.5, 6.0, true),
        (1.0, 0.5, 4.0, true),
        (0.05, 0.3, 3.0, false),
        (0.1, 0.2, 5.0, false),
    ] {
        let mut worst = f64::NEG_INFINITY;
        let mut peak_iterations = 0;
        for level_db in [-40.0f32, -20.0, -12.0, -6.0, 0.0, 6.0, 12.0] {
            let a = 10f32.powf(level_db / 20.0);
            for kind in 0..3 {
                let mut rc = NonlinearRc::diode_clipper(&RcClipperConfig {
                    tau_ms,
                    threshold,
                    hardness,
                });
                rc.prepare(fs);
                let mut lcg: u32 = 7;
                let mut v_full = 0.0f64;
                let (mut peak, mut power) = (0.0f64, 0.0f64);
                for n in 0..12_000 {
                    let x = match kind {
                        0 => a * (core::f32::consts::TAU * 220.0 * n as f32 / fs).sin(),
                        1 => a * (core::f32::consts::TAU * 3_000.0 * n as f32 / fs).sin(),
                        _ => {
                            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            a * ((lcg >> 8) as f32 / (1u32 << 23) as f32 - 1.0)
                        }
                    };
                    let y = rc.tick(x);
                    v_full = rc.series(f64::from(x), v_full, 0.0).0;
                    let full = (f64::from(x) - v_full) as f32;
                    peak = peak.max(f64::from((y - full).abs()));
                    power += f64::from(full) * f64::from(full);
                }
                let rms = (power / 12_000.0).sqrt();
                if peak > 0.0 {
                    worst = worst.max(20.0 * (peak / rms).log10());
                }
                peak_iterations = peak_iterations.max(rc.stats().peak_iterations);
                assert_eq!(rc.stats().capped, 0, "τ {tau_ms}: an unsettled solve");
            }
        }
        println!("τ {tau_ms} ms, threshold {threshold}, hardness {hardness}: worst {worst:.1} dB, at most {peak_iterations} steps");
        assert!(worst < LIMIT_DB, "τ {tau_ms} ms: {worst:.1} dB");
        if soft {
            assert!(
                peak_iterations <= 2,
                "τ {tau_ms} ms: {peak_iterations} steps"
            );
        }
    }
}
