//! A decoded controller event with its source and time.

/// One event from a source: a note (with its id, its velocity at the
/// source's resolution and MIDI 2.0's pitch attribute), a channel
/// controller, or one note's own expression (MPE, or MIDI 2.0's
/// per-note messages), as the source's `stave_core::mpe::Decoder` reads
/// it in `stave-midi`. Note ids are the source's own: fresh at every
/// note on, per source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Message {
    /// The source's [`crate::Source::id`].
    pub source: u32,
    /// Host time in [`crate::host_now`]'s ticks. macOS: the packet's
    /// timestamp, or the time the receive callback ran when the sender
    /// left it zero. Windows: the driver's millisecond timestamp. Linux:
    /// the time the read thread took the event. Convert with
    /// [`crate::host_to_nanos`], or place it on the audio device's clock
    /// with a [`crate::ClockMap`].
    pub time: u64,
    /// What the source played.
    pub event: stave_core::EventKind,
}
