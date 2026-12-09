//! Live MIDI input for the Bitdepth DAW: `stave-midi`'s input from
//! every source, each message decoded and passed through a lock-free
//! ring.
//!
//! - [`sources`]: every MIDI source in the system, with display names.
//! - [`Input::open`]: one input connected to all sources, following
//!   hot-plug so a newly plugged keyboard connects without a reopen.
//! - [`Receiver::drain`]: drains controller events, optionally waking a dedicated consumer.
//! - [`host_to_nanos`], [`host_now`]: place a [`Message::time`] (host
//!   ticks) on the DAW's clock.
//! - [`VirtualSource`]: a source this process publishes, for loopback
//!   tests.
//!
//! The systems' APIs (CoreMIDI, WinMM, the ALSA sequencer), what each
//! gives as a source, as hot-plug and as a message's time, are
//! `stave-midi`'s; see its documentation. Without a backend (wasm)
//! [`sources`] is empty and [`Input::open`] / [`VirtualSource::new`]
//! return an error.

mod channel;
mod message;

pub use channel::Receiver;
pub use message::{Kind, Message};
pub use stave_midi::{host_now, host_to_nanos, sources, Source, VirtualSource};

use channel::channel;

/// The name the system shows for the DAW's end (its CoreMIDI client,
/// its ALSA sequencer client).
const CLIENT: &str = "Bitdepth";

/// Live MIDI input from every source. Dropping it disconnects and stops
/// delivery; the [`Receiver`] then just stays empty.
pub struct Input {
    _input: stave_midi::Input,
}

impl Input {
    /// Connects every current source, and follows hot-plug from then on.
    pub fn open() -> Result<(Input, Receiver), String> {
        let (mut sink, unconnected) = channel();
        let push = move |source, time, raw| {
            let kind = Kind::from_raw(raw);
            sink.push(Message { source, time, kind });
        };
        let input = stave_midi::Input::open(CLIENT, |_| true, push, unconnected.waker())?;
        let receiver = unconnected.receiver(input.lost());
        Ok((Input { _input: input }, receiver))
    }
}
