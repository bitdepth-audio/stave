//! A decoded MIDI 1.0 message with its source and arrival time.

/// One channel or system message from a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    /// The source's [`crate::Source::id`].
    pub source: u32,
    /// Host time in [`crate::host_now`]'s ticks. macOS: the packet's
    /// timestamp, or the time the read callback ran when the sender left
    /// it zero. Windows: the driver's millisecond timestamp. Linux: the
    /// time the read thread took the event. Convert with
    /// [`crate::host_to_nanos`].
    pub time: u64,
    /// What the message says.
    pub kind: Kind,
}

/// The message itself. Channels are 0–15; data values are 0–127.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Note on with velocity 1–127.
    NoteOn { ch: u8, key: u8, vel: u8 },
    /// Note off; a note on with velocity 0 also arrives as this, with `vel` 0.
    NoteOff { ch: u8, key: u8, vel: u8 },
    /// Control change.
    Cc { ch: u8, cc: u8, value: u8 },
    /// Pitch bend, −8192 to 8191, 0 at rest.
    PitchBend { ch: u8, value: i16 },
    /// Any other complete channel or system common message: poly and
    /// channel pressure, program change, MTC quarter frame, song
    /// position, song select, tune request. Unused data bytes are 0.
    Other { status: u8, data: [u8; 2] },
}
