//! [`VirtualSource`]: a MIDI source this process publishes, for loopback
//! tests and for routing generated MIDI to other programs.

use std::ffi::CString;

use alsa::seq::{Addr, MidiEvent, PortCap, PortType, Seq};
use alsa::Direction;

use super::failed;
use super::ports::readable;

/// A sequencer client with one readable port.
pub struct VirtualSource {
    seq: Seq,
    me: Addr,
}

impl VirtualSource {
    /// Publishes a source named `name`; other clients see it appear (a
    /// port start announcement).
    pub fn new(name: &str) -> Result<VirtualSource, String> {
        let name = CString::new(name).map_err(|e| format!("source name: {e}"))?;
        let seq = Seq::open(None, Some(Direction::Playback), false)
            .map_err(failed("opening the ALSA sequencer"))?;
        seq.set_client_name(&name)
            .map_err(failed("naming the sequencer client"))?;
        let port = seq
            .create_simple_port(
                &name,
                PortCap::READ | PortCap::SUBS_READ,
                PortType::MIDI_GENERIC | PortType::APPLICATION,
            )
            .map_err(failed("creating the sequencer port"))?;
        let client = seq
            .client_id()
            .map_err(failed("reading the sequencer client's number"))?;
        let me = Addr { client, port };
        Ok(VirtualSource { seq, me })
    }

    /// The source's [`crate::Source::id`], or 0 if it cannot be read.
    pub fn id(&self) -> u32 {
        readable(&self.seq)
            .into_iter()
            .find(|(addr, _)| *addr == self.me)
            .map_or(0, |(_, source)| source.id)
    }

    /// Sends `bytes` (whole MIDI messages) to every subscriber, now.
    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        let mut encoder =
            MidiEvent::new(bytes.len() as u32).map_err(failed("creating the MIDI encoder"))?;
        let mut rest = bytes;
        while !rest.is_empty() {
            let (used, event) = encoder.encode(rest).map_err(failed("encoding MIDI"))?;
            if used == 0 {
                return Err("encoding MIDI: the encoder took no bytes".into());
            }
            rest = &rest[used..];
            if let Some(mut event) = event {
                event.set_source(self.me.port);
                event.set_subs();
                event.set_direct();
                self.seq
                    .event_output(&mut event)
                    .map_err(failed("queueing a sequencer event"))?;
            }
        }
        self.seq
            .drain_output()
            .map_err(failed("sending sequencer events"))?;
        Ok(())
    }

    /// [`send`](Self::send) with a sender's timestamp, which the ALSA
    /// sequencer cannot carry to an input: the input stamps each event
    /// when its read thread takes it. An error, rather than a send whose
    /// time is silently replaced.
    pub fn send_at(&self, _bytes: &[u8], _time: u64) -> Result<(), String> {
        Err(
            "the ALSA sequencer input stamps events on arrival: a sender's time does not travel"
                .into(),
        )
    }
}
