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

/// What an [`Input`](crate::Input) knows of one connected source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceStatus {
    pub id: u32,
    /// Member channels of its lower MPE zone (0: no zone, plain MIDI);
    /// from its MPE configuration message, or forced.
    pub lower_zone: u8,
    /// The upper zone's member channels.
    pub upper_zone: u8,
    /// Whether the zone is forced by [`Input::set_mpe`](crate::Input::set_mpe).
    pub forced: bool,
    /// Packets that were not understood (undefined or truncated UMP):
    /// counted, never silently dropped.
    pub unsupported: u64,
}
