//! Off macOS: the same API with no MIDI backend.

use crate::channel::Receiver;
use crate::source::Source;

const UNSUPPORTED: &str = "MIDI input needs CoreMIDI (macOS only)";

/// No sources off macOS.
pub fn sources() -> Vec<Source> {
    Vec::new()
}

/// Host ticks are taken to be nanoseconds off macOS.
pub fn host_to_nanos(ticks: u64) -> u64 {
    ticks
}

/// Always 0 off macOS.
pub fn host_now() -> u64 {
    0
}

/// Live MIDI input; never opens off macOS.
pub struct Input {
    _private: (),
}

impl Input {
    /// Always an error off macOS.
    pub fn open() -> Result<(Input, Receiver), String> {
        Err(UNSUPPORTED.into())
    }
}

/// A virtual source; never created off macOS.
pub struct VirtualSource {
    _private: (),
}

impl VirtualSource {
    /// Always an error off macOS.
    pub fn new(_name: &str) -> Result<VirtualSource, String> {
        Err(UNSUPPORTED.into())
    }

    /// Unreachable: no value exists.
    pub fn id(&self) -> u32 {
        0
    }

    /// Unreachable: no value exists.
    pub fn send(&self, _bytes: &[u8]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
}
