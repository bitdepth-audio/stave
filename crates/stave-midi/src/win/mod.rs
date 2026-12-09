//! The WinMM backend.
//!
//! API choice: `midiIn*` (WinMM), present on every Windows and callable
//! from plain C function pointers. It has no virtual ports and no device
//! notification without a window, so [`VirtualSource`] is the
//! unsupported one and hot-plug is read from the device list
//! (`input.rs`). WinRT MIDI and Windows MIDI Services have both, behind
//! COM activation this crate would have to hand-write.

mod devices;
#[cfg(test)]
mod fake;
mod ffi;
mod hub;
mod input;
mod midi_in_proc;

pub use crate::clock::{host_now, host_to_nanos};
pub use crate::no_virtual_source::VirtualSource;
pub use devices::sources;
pub(crate) use input::Input;
