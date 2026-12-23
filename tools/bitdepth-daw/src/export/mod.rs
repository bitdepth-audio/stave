//! Export and bounce: offline renders of the session, faster than real
//! time, through the live engine itself.
//!
//! A render borrows the running engine from the device (the stream keeps
//! going, playing silence), submits a render graph — the live graph with
//! `Capture` taps added, input monitoring and the
//! metronome left out — and drives it block by block from a render
//! thread, then hands it back with the live graph. Every plugin renders
//! with the state it has; nothing is opened twice, nothing is
//! re-prepared, and automation and MIDI play exactly as they do live.
//! Playback waits while a render runs; that is the price of
//! one-instance fidelity (the alternative, a second engine with a copy
//! of every plugin restored from saved state, doubles memory and can
//! drift from what is heard).
//!
//! The same render serves exports (Main and dry stems to WAV, with
//! loudness), bounce in place and freeze (a track after its plugin
//! chain, before its fader).

mod capture;
mod deliver;
mod dialog;
mod job;
mod loudness;
mod options;
pub mod render;
mod span;
mod spool;
pub mod smf;
mod taps;
mod wav;

#[cfg(test)]
mod expressive_tests;
#[cfg(test)]
mod tests;

pub use deliver::{deliver, outcome_json, Mixdown, StemMetadata};
pub use dialog::Dialog;
pub use job::{Job, Outcome, RenderError, RenderKind};
pub use options::{Normalize, Options, Range};
pub use render::Plan;
pub use span::{frozen_region, range_seconds, track_span};
pub use spool::{sweep, Take};
pub use taps::{Point, Taps};
pub use wav::{Format, Writer};
