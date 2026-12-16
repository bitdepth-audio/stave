//! [`VirtualSource`] where the system cannot publish one.

const UNSUPPORTED: &str = "this platform's MIDI API cannot publish a virtual source";

/// A virtual source; never created on this platform.
pub struct VirtualSource {
    _private: (),
}

impl VirtualSource {
    /// Always an error on this platform.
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

    /// Unreachable: no value exists.
    pub fn send_at(&self, _bytes: &[u8], _time: u64) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
}
