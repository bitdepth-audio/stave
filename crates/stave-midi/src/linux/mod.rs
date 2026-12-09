//! The ALSA sequencer backend.
//!
//! API choice: the sequencer, not raw MIDI. It routes between programs
//! as well as from hardware, announces ports as they come and go, and
//! lets any client publish a port (a [`VirtualSource`]); raw MIDI opens
//! one device exclusively and has none of the three.

mod decode;
mod input;
mod ports;
mod virtual_source;

pub use crate::clock::{host_now, host_to_nanos};
pub(crate) use input::Input;
pub use ports::sources;
pub use virtual_source::VirtualSource;

/// `"<what>: <ALSA's error>"`, for `map_err`.
fn failed(what: &'static str) -> impl Fn(alsa::Error) -> String {
    move |e| format!("{what}: {e}")
}
