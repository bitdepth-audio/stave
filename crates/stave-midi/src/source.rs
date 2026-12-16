//! A MIDI source as listed by [`crate::sources`].

/// One source endpoint (a keyboard's output, a virtual source, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Stable across replugs and reboots. macOS: `kMIDIPropertyUniqueID`.
    /// Windows and Linux: a hash of the name, plus the source's place
    /// among those of the same name.
    ///
    /// A message's source is the ID the source was listed under when
    /// the input connected it, for as long as that connection lives.
    /// The two differ only on Windows and Linux, for a source whose
    /// earlier namesake has left since: it lists one place up, and its
    /// messages keep the ID they had.
    pub id: u32,
    /// The display name, e.g. "Arturia KeyStep 37".
    pub name: String,
}

/// What an input knows of one connected source (see
/// [`crate::Input::statuses`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceStatus {
    /// Its [`Source::id`], as its messages carry it.
    pub id: u32,
    /// Member channels of its lower MPE zone (0: no zone, plain MIDI),
    /// from its MPE configuration message or forced
    /// ([`crate::Input::set_mpe`]). Always 0 for an input that delivers
    /// messages: only an event input decodes.
    pub lower_zone: u8,
    /// The upper zone's member channels.
    pub upper_zone: u8,
    /// Whether a lower zone is forced by [`crate::Input::set_mpe`].
    pub forced: bool,
    /// What could not be read from it: packets cut short, and (event
    /// inputs) messages the decoder has no place for. Counted, never
    /// dropped silently.
    pub unsupported: u64,
}
