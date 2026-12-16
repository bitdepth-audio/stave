//! A source connection's refcon, the same for both receive callbacks
//! (`read_proc.rs`'s MIDI 1.0 packets, `receive.rs`'s UMP): the port it
//! delivers through and the source's state.

use std::sync::Arc;

use crate::port::{Deliver, Port};
use crate::source_state::SourceState;

/// Lives in the hub, which keeps it until after the port is disposed.
pub(super) struct Conn {
    /// The input's port; it outlives the CoreMIDI port too.
    pub(super) deliver: *const Port<Deliver>,
    pub(super) state: Arc<SourceState>,
}

impl Conn {
    /// Runs `f` with the input's deliver, inside the port's turn, unless
    /// a call is already in it: CoreMIDI calls one port's callback from
    /// one thread, so that can only be a re-entry, which loses its
    /// packets (counted) instead of delivering beside the call in
    /// progress.
    pub(super) fn deliver(&self, f: impl FnOnce(&mut Deliver, &SourceState) -> bool) {
        // SAFETY: a connection's port outlives it: the hub frees its
        // connections and the input its port only after disposing the
        // CoreMIDI port (and a test keeps its port beside its connection).
        let port = unsafe { &*self.deliver };
        port.with(0, |deliver| f(deliver, &self.state));
    }
}
