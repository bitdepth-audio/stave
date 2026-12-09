//! The wave digital elements a hand-built tree uses: adapted one-ports
//! (a resistive voltage source, a capacitor) and the parallel adaptor
//! that joins them.
//!
//! Every element follows one convention (Fettweis; Werner's thesis
//! §1.2): at a port of resistance `R` with voltage `v` and current `j`
//! flowing *into* the element at its `+` terminal, the wave arriving at
//! the element is `α = v + R·j` and the wave it sends back is
//! `β = v − R·j`. [`OnePort::reflected`] is `β`, [`OnePort::incident`]
//! takes `α`. An adapted element's `β` never depends on this sample's
//! `α`, which is what lets a tree compute in one pass up and one down.

use super::OnePort;

/// An ideal voltage source behind a series resistance `ohms`:
/// `v = volts + ohms·j`, so `β = volts`.
#[derive(Clone, Debug)]
pub struct ResistiveSource {
    pub ohms: f64,
    pub volts: f64,
}

impl OnePort for ResistiveSource {
    fn resistance(&self) -> f64 {
        self.ohms
    }
    fn reflected(&mut self) -> f64 {
        self.volts
    }
    fn incident(&mut self, _: f64) {}
}

/// A capacitor by the bilinear transform: `R = T/2C` at its sample
/// rate, `β[n] = α[n−1]` (the wave it stored last sample).
#[derive(Clone, Debug)]
pub struct Capacitor {
    farads: f64,
    sample_rate: f64,
    ohms: f64,
    state: f64,
}

impl Capacitor {
    pub fn new(farads: f64) -> Self {
        let mut c = Self {
            farads,
            sample_rate: 1.0,
            ohms: 1.0,
            state: 0.0,
        };
        c.set_farads(farads);
        c
    }

    /// Re-derive the port resistance for `sample_rate`; clears state.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sample_rate = f64::from(sample_rate);
        self.set_farads(self.farads);
        self.reset();
    }

    pub const fn farads(&self) -> f64 {
        self.farads
    }

    /// A value change keeps the stored wave: no allocation, no reset.
    pub fn set_farads(&mut self, farads: f64) {
        self.farads = farads;
        self.ohms = 1.0 / (2.0 * farads * self.sample_rate);
    }

    pub fn reset(&mut self) {
        self.state = 0.0;
    }
}

impl OnePort for Capacitor {
    fn resistance(&self) -> f64 {
        self.ohms
    }
    fn reflected(&mut self) -> f64 {
        self.state
    }
    fn incident(&mut self, wave: f64) {
        self.state = wave;
    }
    fn prepare(&mut self, sample_rate: f32) {
        Capacitor::prepare(self, sample_rate);
    }
}

/// Two ports sharing one voltage: `G = G₁ + G₂`, `β = Σ (Gₖ/G)·βₖ`,
/// `αₖ = α + β − βₖ`.
#[derive(Clone, Debug)]
pub struct Parallel<A, B> {
    pub left: A,
    pub right: B,
    left_wave: f64,
    right_wave: f64,
    up_wave: f64,
}

impl<A: OnePort, B: OnePort> Parallel<A, B> {
    pub fn new(left: A, right: B) -> Self {
        Self {
            left,
            right,
            left_wave: 0.0,
            right_wave: 0.0,
            up_wave: 0.0,
        }
    }

    /// The wave the adaptor sends up when its children send `left` and
    /// `right`: `β = Σ (Gₖ/G)·βₖ`.
    pub fn up(&self, left: f64, right: f64) -> f64 {
        let (gl, gr) = (1.0 / self.left.resistance(), 1.0 / self.right.resistance());
        let share = gl / (gl + gr);
        share * left + (1.0 - share) * right
    }

    /// The wave a child that sent `own` gets back, the adaptor having
    /// sent `up` and received `down`: `αₖ = α + β − βₖ`.
    pub fn to_child(down: f64, up: f64, own: f64) -> f64 {
        down + up - own
    }
}

impl<A: OnePort, B: OnePort> OnePort for Parallel<A, B> {
    fn resistance(&self) -> f64 {
        let (rl, rr) = (self.left.resistance(), self.right.resistance());
        rl * rr / (rl + rr)
    }
    fn reflected(&mut self) -> f64 {
        self.left_wave = self.left.reflected();
        self.right_wave = self.right.reflected();
        self.up_wave = self.up(self.left_wave, self.right_wave);
        self.up_wave
    }
    fn incident(&mut self, wave: f64) {
        self.left
            .incident(Self::to_child(wave, self.up_wave, self.left_wave));
        self.right
            .incident(Self::to_child(wave, self.up_wave, self.right_wave));
    }
    fn prepare(&mut self, sample_rate: f32) {
        self.left.prepare(sample_rate);
        self.right.prepare(sample_rate);
    }
}

#[cfg(test)]
mod tests;
