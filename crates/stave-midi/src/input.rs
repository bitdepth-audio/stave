//! [`Input`]: the system's MIDI input, delivered to a callback.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::platform;
use crate::port::{Deliver, Port};
use crate::source::Source;

/// Live MIDI input from the sources a caller wants. Dropping it
/// disconnects them; nothing is delivered once the drop returns.
pub struct Input {
    _backend: platform::Input,
    lost: Lost,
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
        let lost = Arc::new(AtomicU64::new(0));
        let deliver: Deliver = Box::new(deliver);
        let port = Port::new(deliver, lost.clone(), wake);
        let backend = platform::Input::open(client, Box::new(wanted), port)?;
        Ok(Input {
            _backend: backend,
            lost: Lost(lost),
        })
    }

    /// The count of what this input lost before `deliver`; it can be
    /// kept and read after the input is gone.
    pub fn lost(&self) -> Lost {
        self.lost.clone()
    }
}
