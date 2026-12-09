use super::*;

/// One sample of a tree left open at its root (`j = 0`, so the wave
/// comes straight back): the root port's voltage.
fn open_circuit<T: OnePort>(tree: &mut T) -> f64 {
    let wave = tree.reflected();
    tree.incident(wave);
    wave
}

/// RC low-pass to a step: the bilinear capacitor tracks the exact
/// 1 − exp(−t/RC) closely when RC spans many samples.
#[test]
fn rc_step_follows_its_time_constant() {
    let (rate, r, c) = (192_000.0f32, 1e3, 100e-9);
    let mut cap = Capacitor::new(c);
    cap.prepare(rate);
    let mut tree = Parallel::new(
        ResistiveSource {
            ohms: r,
            volts: 1.0,
        },
        cap,
    );
    let mut worst: f64 = 0.0;
    for n in 1..=960 {
        let v = open_circuit(&mut tree);
        let t = n as f64 / f64::from(rate);
        worst = worst.max((v - (1.0 - (-(t - 0.5 / f64::from(rate)) / (r * c)).exp())).abs());
    }
    assert!(worst < 2e-3, "{worst}");
}
