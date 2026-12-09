//! Enumerating CoreMIDI sources and reading their properties.

use super::cf_string::CfString;
use super::ffi::midi::*;
use super::service::service;
use crate::source::Source;

/// Every MIDI source in the system, in CoreMIDI's order.
pub fn sources() -> Vec<Source> {
    // Start the service first so a client created later in the process
    // still notifies on its thread; listing works either way.
    let _ = service();
    endpoints().map(source).collect()
}

/// The source at an endpoint, as [`sources`] lists it.
pub(super) fn source(e: MIDIEndpointRef) -> Source {
    Source {
        id: unique_id(e),
        name: display_name(e),
    }
}

/// The endpoint refs of every source.
pub(super) fn endpoints() -> impl Iterator<Item = MIDIEndpointRef> {
    // SAFETY: no preconditions.
    let n = unsafe { MIDIGetNumberOfSources() };
    // SAFETY: `i` is below the count; a source removed in between yields 0.
    (0..n)
        .map(|i| unsafe { MIDIGetSource(i) })
        .filter(|&e| e != 0)
}

/// `kMIDIPropertyUniqueID`, or 0 if it cannot be read.
pub(super) fn unique_id(e: MIDIEndpointRef) -> u32 {
    let mut v = 0i32;
    // SAFETY: the key is a CoreMIDI constant; `v` is a valid out-pointer.
    // An invalid object leaves `v` untouched and returns an error.
    unsafe { MIDIObjectGetIntegerProperty(e, kMIDIPropertyUniqueID, &mut v) };
    v as u32
}

/// `kMIDIPropertyDisplayName`, or "" if it cannot be read.
fn display_name(e: MIDIEndpointRef) -> String {
    let mut raw = std::ptr::null();
    // SAFETY: the key is a CoreMIDI constant; `raw` is a valid out-pointer.
    let status = unsafe { MIDIObjectGetStringProperty(e, kMIDIPropertyDisplayName, &mut raw) };
    if status != 0 {
        return String::new();
    }
    // SAFETY: the property getter returns a +1 CFString (Copy rule).
    unsafe { CfString::from_create(raw) }
        .map(|s| s.to_string_lossy())
        .unwrap_or_default()
}
