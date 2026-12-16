//! Wave digital filters (Fettweis): every element is a port with a
//! resistance R, exchanging voltage waves a (arriving) and b (leaving),
//! so v = (a + b) / 2 and i = (a − b) / (2R). An adaptor joins ports
//! into one adapted port that reflects without waiting on its parent, so
//! a tree computes in one pass up and one pass down per sample.
//!
//! - [`elements`] — the elements a hand-built tree uses: a resistive
//!   voltage source, a capacitor, and the parallel adaptor;
//! - [`adaa`] — first-order ADAA at a one-port root (DSP.md A1);
//! - [`pair`] — the antiparallel diode pair at a hand-built tree's root
//!   ([`PairMethod`]).

pub mod adaa;
pub mod elements;
pub mod pair;

pub use elements::{Capacitor, Parallel, ResistiveSource};
pub use pair::PairMethod;

/// One port of a tree, seen from its parent.
pub trait OnePort {
    fn resistance(&self) -> f64;
    /// The wave this port sends to its parent.
    fn reflected(&mut self) -> f64;
    /// The wave its parent sends back.
    fn incident(&mut self, wave: f64);
    /// Re-derive port resistances for `sample_rate` (a reactance's, and
    /// everything below an adaptor); clears state. Rate-free ports
    /// ignore it.
    fn prepare(&mut self, _sample_rate: f32) {}
}
