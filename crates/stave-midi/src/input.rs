//! [`Input`]: the system's MIDI input, delivered to a callback as
//! MIDI 1.0 messages or as decoded events.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use stave_core::EventKind;

use crate::deliver::Deliver;
use crate::platform;
use crate::port::Port;
use crate::registry::Sources;
use crate::source::{Source, SourceStatus};

/// Live MIDI input from the sources a caller wants. Dropping it
/// disconnects them; nothing is delivered once the drop returns.
pub struct Input {
    _backend: platform::Input,
    lost: Lost,
    sources: Arc<Sources>,
}

/// An input's count of what it lost before delivery; see
/// [`Input::lost`]. The default counts nothing: no input feeds it.
#[derive(Clone, Debug, Default)]
pub struct Lost(Arc<AtomicU64>);

impl Lost {
    /// Losses so far. Each of these counts one:
    /// - macOS: a packet list whose read callback was re-entered;
    /// - Windows: a message whose callback could not take its turn
    ///   after another device's within its spin limit;
    /// - Linux: an overflow of the kernel's queue for the input, however
    ///   many events it cost.
    pub fn count(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Input {
    /// Connects every source `wanted` accepts, now and as sources come
    /// and go, and delivers their messages.
    ///
    /// - `client`: the name the system shows for this program's end
    ///   (CoreMIDI client, ALSA sequencer client; WinMM shows none).
    /// - `wanted`: asked about a source when it could be connected.
    /// - `deliver(source, time, message)`: one complete channel or
    ///   system common message. `source` is the [`Source::id`] the
    ///   source had when it was connected, `time` is in [`crate::host_now`]'s
    ///   ticks (see the table in the crate's documentation), `message`
    ///   is the status byte and its data bytes as sent, unused ones 0.
    ///   Running status is resolved; realtime bytes and system
    ///   exclusive are not delivered.
    /// - `wake`: called after a callback that delivered, for waking a
    ///   consumer that sleeps.
    ///
    /// `deliver` runs on the system's MIDI thread (CoreMIDI's realtime
    /// receive thread, a WinMM driver thread, the ALSA read thread), so
    /// it must not block. Its calls never overlap, whatever threads the
    /// system calls back on; `wake` runs outside that turn-taking, so a
    /// slow wake delays no other delivery.
    pub fn open(
        client: &str,
        wanted: impl Fn(&Source) -> bool + Send + 'static,
        deliver: impl FnMut(u32, u64, [u8; 3]) + Send + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Input, String> {
        Input::start(client, wanted, Deliver::Messages(Box::new(deliver)), wake)
    }

    /// [`open`](Self::open), delivering what each source plays as
    /// stave-core events: `deliver(source, time, event)`, with `source`,
    /// `time` and the threading as [`open`](Self::open) has them.
    ///
    /// Each source has its own `stave_core::mpe::Decoder`, so a note's
    /// events carry an id fresh at its note on (per source), and MPE
    /// (zones from the controller's configuration message, or forced
    /// with [`set_mpe`](Self::set_mpe)) and MIDI 2.0's per-note pitch,
    /// controllers and pressure arrive as per-note expression. Every
    /// backend's input goes through it:
    ///
    /// - macOS: the port speaks MIDI 2.0 (`MIDIInputPortCreateWithProtocol`),
    ///   so CoreMIDI hands every source over as Universal MIDI Packets at
    ///   full resolution, a MIDI 1.0 source's upconverted;
    /// - Windows and Linux: WinMM and the sequencer carry MIDI 1.0, whose
    ///   messages the decoder reads at their 7 and 14 bits.
    ///
    /// System common and realtime messages are not events.
    pub fn open_events(
        client: &str,
        wanted: impl Fn(&Source) -> bool + Send + 'static,
        deliver: impl FnMut(u32, u64, EventKind) + Send + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Input, String> {
        Input::start(client, wanted, Deliver::Events(Box::new(deliver)), wake)
    }

    fn start(
        client: &str,
        wanted: impl Fn(&Source) -> bool + Send + 'static,
        deliver: Deliver,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Input, String> {
        let lost = Arc::new(AtomicU64::new(0));
        let sources = Arc::new(Sources::default());
        let port = Port::new(deliver, lost.clone(), wake);
        let backend = platform::Input::open(client, Box::new(wanted), port, sources.clone())?;
        Ok(Input {
            _backend: backend,
            lost: Lost(lost),
            sources,
        })
    }

    /// Read source `id` (a [`Source::id`]) as an MPE controller with a
    /// lower zone of `members` member channels (up to 15), for one that
    /// sends no MPE configuration message; 0 follows what it sends
    /// again. Taken at the source's next input, now or once it connects;
    /// the notes sounding on the channels the change touches are
    /// released. Only an event input decodes, so it changes nothing for
    /// one that delivers messages.
    pub fn set_mpe(&self, id: u32, members: u8) {
        self.sources.set_mpe(id, members);
    }

    /// Every connected source's MPE zones and what could not be read
    /// from it, by ID.
    pub fn statuses(&self) -> Vec<SourceStatus> {
        self.sources.statuses()
    }

    /// The count of what this input lost before `deliver`; it can be
    /// kept and read after the input is gone.
    pub fn lost(&self) -> Lost {
        self.lost.clone()
    }
}
