//! Live MIDI input for the Bitdepth DAW: `stave-midi`'s event input
//! from every source, each source's input decoded (notes with ids, MPE
//! and MIDI 2.0 per-note expression) and passed through a lock-free
//! ring.
//!
//! - [`sources`]: every MIDI source in the system, with display names.
//! - [`Input::open`]: one input connected to all sources, following
//!   hot-plug so a newly plugged keyboard connects without a reopen;
//!   [`Input::set_mpe`] forces a controller's MPE zone,
//!   [`Input::statuses`] reports each source's zones and what could not
//!   be read from it.
//! - [`Receiver::drain`]: drains controller events, optionally waking a dedicated consumer.
//! - [`host_to_nanos`], [`host_now`]: place a [`Message::time`] (host
//!   ticks) on the DAW's clock; [`ClockMap`] moves it onto the audio
//!   device's.
//! - [`VirtualSource`]: a source this process publishes, for loopback
//!   tests.
//!
//! The systems' APIs (CoreMIDI, WinMM, the ALSA sequencer), what each
//! gives as a source, as hot-plug and as a message's time, and how MIDI
//! 2.0 reaches the decoder, are `stave-midi`'s; see its documentation.
//! Without a backend (wasm) [`sources`] is empty and [`Input::open`] /
//! [`VirtualSource::new`] return an error.

mod channel;
mod clock_map;
mod message;

pub use channel::Receiver;
pub use clock_map::ClockMap;
pub use message::Message;
pub use stave_midi::{host_now, host_to_nanos, sources, Source, SourceStatus, VirtualSource};

use channel::channel;

/// The name the system shows for the DAW's end (its CoreMIDI client,
/// its ALSA sequencer client).
const CLIENT: &str = "Bitdepth";

/// Live MIDI input from every source. Dropping it disconnects and stops
/// delivery; the [`Receiver`] then just stays empty.
pub struct Input {
    input: stave_midi::Input,
}

impl Input {
    /// Connects every current source, and follows hot-plug from then on.
    pub fn open() -> Result<(Input, Receiver), String> {
        let (mut sink, unconnected) = channel();
        let push = move |source, time, event| {
            sink.push(Message {
                source,
                time,
                event,
            })
        };
        let input = stave_midi::Input::open_events(CLIENT, |_| true, push, unconnected.waker())?;
        let receiver = unconnected.receiver(input.lost());
        Ok((Input { input }, receiver))
    }

    /// Read source `id` as an MPE controller with a lower zone of
    /// `members` member channels (15 for a whole-keyboard MPE
    /// controller), for one that sends no MPE configuration message; 0
    /// follows what it sends. Notes sounding on the channels it touches
    /// are released.
    pub fn set_mpe(&self, id: u32, members: u8) {
        self.input.set_mpe(id, members);
    }

    /// Every connected source's MPE zones and count of what could not be
    /// read from it.
    pub fn statuses(&self) -> Vec<SourceStatus> {
        self.input.statuses()
    }
}
