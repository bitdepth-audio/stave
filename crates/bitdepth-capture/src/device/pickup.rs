//! **Pickup** — the tone of a magnetic pickup into an instrument cable:
//! a resonant second-order low-pass (the coil's inductance against the
//! cable's capacitance), the colour that makes a DI sound like a DI.
//! RBJ cookbook coefficients, run in `f64`.

use core::f64::consts::TAU;

/// A pickup's resonance.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Pickup {
    pub resonance_hz: f64,
    pub q: f64,
}

/// A single-coil-into-a-cable guitar pickup.
pub const GUITAR: Pickup = Pickup {
    resonance_hz: 4_500.0,
    q: 1.6,
};
/// A passive bass pickup.
pub const BASS: Pickup = Pickup {
    resonance_hz: 2_600.0,
    q: 1.2,
};

/// Filter `x` in place through the pickup.
pub fn apply(x: &mut [f32], p: Pickup, sample_rate: f64) {
    let w = TAU * p.resonance_hz.min(0.45 * sample_rate) / sample_rate;
    let alpha = w.sin() / (2.0 * p.q);
    let cos = w.cos();
    let a0 = 1.0 + alpha;
    let b0 = (1.0 - cos) / 2.0 / a0;
    let b1 = (1.0 - cos) / a0;
    let a1 = -2.0 * cos / a0;
    let a2 = (1.0 - alpha) / a0;
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    for v in x.iter_mut() {
        let x0 = f64::from(*v);
        let y = b0 * x0 + b1 * x1 + b0 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y;
        *v = y as f32;
    }
}
