//! A MIDI source as listed by [`crate::sources`].

/// One source endpoint (a keyboard's output, a virtual source, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Stable across replugs and reboots; the same value as
    /// [`crate::Message::source`]. macOS: `kMIDIPropertyUniqueID`.
    /// Windows and Linux: a hash of the name.
    pub id: u32,
    /// The display name, e.g. "Arturia KeyStep 37".
    pub name: String,
}
