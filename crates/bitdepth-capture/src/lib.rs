//! **bitdepth-capture** — the DSP and dataset side of capturing physical
//! hardware. The Bitdepth DAW plays a signal out of an interface output,
//! records the hardware's return sample-locked, and hands the recording
//! here.
//!
//! Two kinds of capture:
//!
//! * [`ir`] — impulse responses (a cab through a mic, a reverb, a room)
//!   from repeated exponential sine sweeps (Farina);
//! * [`device`] — a nonlinear device (amp, preamp, pedal, modeller) driven
//!   with the `bitdepth-capture-v1` signal, aligned sample-exact so a
//!   model can be trained on input → output.
//!
//! Both end in a capture folder, the dataset format in [`dataset`]
//! (`capture.json`, `input.wav`, `output.wav`, and `ir.wav` for an IR).
//!
//! Everything except [`dataset`]'s reading and writing is a pure
//! function of its inputs: signals are seeded, so the same plan gives the
//! same samples on every machine.

pub mod dataset;
pub mod device;
pub mod ir;

mod align;
mod clip;
mod deconvolve;
mod level;
mod low_cut;
mod peak;
mod recording;
mod rng;
mod segment;
mod sweep;

pub use dataset::{read_capture, write_capture, Capture, Kind, Manifest, Quality};
pub use segment::{Role, Segment};
