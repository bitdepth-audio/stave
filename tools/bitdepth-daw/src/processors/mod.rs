//! The studio's own engine processors.

mod fader;
mod metronome;
mod pick;
mod place;
mod playlist;
mod probe;
mod scanner;
mod sequencer;
#[cfg(all(test, unix))]
mod sequencer_bench;

pub use fader::{Fader, Law};
pub use metronome::Metronome;
pub use pick::Pick;
pub use place::Place;
pub use playlist::{Playlist, Region};
pub use probe::{Probe, ProbeResult, ProbeStatus, TAIL_S};
pub use scanner::{ScanReport, Scanner};
pub use sequencer::{NotesWriter, Sequenced, Timed, TimedExpr, TimedNoteExpr};
