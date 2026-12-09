//! A decoded controller event with its source and arrival time.

/// One event from a source: a note (with its id, 16-bit velocity and
/// MIDI 2.0 pitch), a channel controller, or one note's own expression
/// (MPE or MIDI 2.0 per-note), as stave-core's
/// [`mpe::Decoder`](stave_core::mpe::Decoder) reads it. Note ids are
/// the source's own: fresh for every note-on, per source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Message {
    /// The source's `kMIDIPropertyUniqueID` (see [`crate::Source::id`]).
    pub source: u32,
    /// Host time in `mach_absolute_time` ticks: the packet's timestamp,
    /// or the time the read callback ran when the sender left it zero.
    /// Convert with [`crate::host_to_nanos`].
    pub time: u64,
    /// What the source played.
    pub event: stave_core::EventKind,
}
