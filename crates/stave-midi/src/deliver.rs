//! What an input delivers to: the caller's callback, taking MIDI 1.0
//! messages ([`crate::Input::open`]) or decoded events
//! ([`crate::Input::open_events`]). Every backend hands its input to a
//! source's [`SourceState`](crate::source_state::SourceState), which
//! reads it the one way this says.

use stave_core::EventKind;

/// The caller's callback, in one of its two forms. A backend's port
/// holds it; one call at a time reaches it (see [`crate::port::Port`]).
pub(crate) enum Deliver {
    /// `(source, time, message)`: a complete channel or system common
    /// message, its status byte and data bytes, unused ones 0.
    Messages(Box<dyn FnMut(u32, u64, [u8; 3]) + Send>),
    /// `(source, time, event)`: a note with its id, a channel
    /// controller, or one note's own expression, as
    /// `stave_core::mpe::Decoder` reads the source's input.
    Events(Box<dyn FnMut(u32, u64, EventKind) + Send>),
}

impl Deliver {
    /// Whether the caller takes decoded events (then a backend that can
    /// should hand over MIDI 2.0 as it is: macOS's UMP port).
    pub(crate) fn takes_events(&self) -> bool {
        matches!(self, Deliver::Events(_))
    }
}
