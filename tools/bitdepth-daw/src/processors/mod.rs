//! The studio's own engine processors.

mod fader;
mod metronome;
mod pick;
mod place;
mod probe;
mod playlist;
mod scanner;
mod sequencer;

pub use fader::{Fader, Law};
pub use metronome::Metronome;
pub use pick::Pick;
pub use place::Place;
pub use probe::{Probe, ProbeResult, ProbeStatus, TAIL_S};
pub use playlist::{Playlist, Region};
pub use scanner::{ScanReport, Scanner};
pub use sequencer::{NotesWriter, Sequenced, Timed, TimedExpr};
