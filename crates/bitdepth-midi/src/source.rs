//! A MIDI source as listed by [`crate::sources`].

/// One source endpoint (a keyboard's output, a virtual source, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Stable across replugs and reboots. macOS: `kMIDIPropertyUniqueID`.
    /// Windows and Linux: a hash of the name, plus the source's place
    /// among those of the same name.
    ///
    /// [`crate::Message::source`] is the ID the source was listed under
    /// when the input connected it, for as long as that connection
    /// lives. The two differ only on Windows and Linux, for a source
    /// whose earlier namesake has left since: it lists one place up,
    /// and its messages keep the ID they had.
    pub id: u32,
    /// The display name, e.g. "Arturia KeyStep 37".
    pub name: String,
}
