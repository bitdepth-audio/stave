//! A MIDI source as listed by [`crate::sources`].

/// One source endpoint (a keyboard's output, a virtual source, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// `kMIDIPropertyUniqueID`, stable across replugs and reboots; the
    /// same value as [`crate::Message::source`].
    pub id: u32,
    /// `kMIDIPropertyDisplayName`, e.g. "Arturia KeyStep 37".
    pub name: String,
}
