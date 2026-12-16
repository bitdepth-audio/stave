//! Targets with no MIDI backend (wasm): the same API, never an input.

use std::sync::Arc;

use crate::port::{Deliver, Port, Wanted};
use crate::registry::Sources;
use crate::source::Source;

pub use crate::no_virtual_source::VirtualSource;

/// No sources without a backend.
pub fn sources() -> Vec<Source> {
    Vec::new()
}

/// Host ticks are taken to be nanoseconds without a backend.
pub fn host_to_nanos(ticks: u64) -> u64 {
    ticks
}

/// Always 0 without a backend.
pub fn host_now() -> u64 {
    0
}

/// Live MIDI input; never opens without a backend.
pub(crate) struct Input {
    _private: (),
}

impl Input {
    /// Always an error without a backend.
    pub(crate) fn open(
        _client: &str,
        _wanted: Wanted,
        _port: Port<Deliver>,
        _sources: Arc<Sources>,
    ) -> Result<Input, String> {
        Err("no MIDI backend for this platform".into())
    }
}
