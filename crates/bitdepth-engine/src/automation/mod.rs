//! Sample-accurate parameter automation, shaped like Ableton's.
//!
//! A lane is a list of [`Point`]s (beat, normalized value, curve). The UI
//! thread replaces the whole list with [`LaneWriter::publish`]; the audio
//! thread evaluates it per sample with [`LaneReader::render`], or through
//! [`Automated`] inside a processor. The two ends share a lock-free
//! [triple buffer](crate::triple) of preallocated slots: neither side waits, the reader
//! never allocates, and it always sees one whole list.

mod automated;
mod cursor;
mod error;
mod lane;
mod point;

pub use automated::Automated;
pub use error::PublishError;
pub use lane::{Lane, LaneReader, LaneWriter};
pub use point::{warp, Point, CURVE_STEEPNESS};
