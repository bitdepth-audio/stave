//! [`Input`]: one sequencer client and input port subscribed to every
//! readable port, read on a thread of its own.
//!
//! Hot-plug: the port is also subscribed to the kernel's announce port,
//! so a port starting or exiting arrives as an event on the same thread,
//! which then subscribes to what appeared and forgets what left
//! ([`hotplug::diff`]).
//!
//! Time: an event is stamped when the read thread takes it. The kernel
//! can stamp at delivery instead, but only against a running queue, whose
//! timer then ticks for as long as the input is open.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;

use alsa::seq::{Addr, EventType, MidiEvent, PortCap, PortSubscribe, PortType, Seq};
use alsa::Direction;

use super::failed;
use super::ports::readable;
use crate::channel::{channel, Receiver, Sink};
use crate::clock::host_now;
use crate::hotplug;
use crate::message::Message;
use crate::parser::Parser;

// errno values, the same on every Linux architecture.
const EINTR: i32 = 4;
const EBUSY: i32 = 16;
const ENOSPC: i32 = 28;
const ENOTSUP: i32 = 95;

/// Live MIDI input from every port. Dropping it closes the client and
/// stops delivery; the [`Receiver`] then just stays empty.
pub struct Input {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    /// Creates the client and port, subscribes to every current port,
    /// and follows hot-plug from then on.
    pub fn open() -> Result<(Input, Receiver), String> {
        let (sink, receiver) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (opened, ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("bitdepth-midi".into())
            .spawn({
                let stop = stop.clone();
                // The client lives and dies here: its handle is not `Sync`
                // and its decoder not `Send`.
                move || match Session::open() {
                    Ok(session) => {
                        let _ = opened.send(Ok(()));
                        session.read(sink, &stop);
                    }
                    Err(e) => {
                        let _ = opened.send(Err(e));
                    }
                }
            })
            .map_err(|e| format!("spawning the MIDI thread: {e}"))?;
        ready
            .recv()
            .map_err(|_| "the MIDI thread exited during setup".to_string())??;
        let thread = Some(thread);
        Ok((Input { stop, thread }, receiver))
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The read thread sleeps in a blocking read. Any client opening
        // is announced to it, which wakes it to see `stop`. Should the
        // sequencer refuse even that, the thread is left to end at its
        // next event instead of being waited for.
        if Seq::open(None, Some(Direction::Capture), false).is_ok() {
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// The client, its port, and the ports subscribed to it.
struct Session {
    seq: Seq,
    me: Addr,
    /// Sequencer events back to MIDI bytes, for the shared parser.
    decoder: MidiEvent,
    /// Each subscribed port and the source ID its messages carry, fixed
    /// when it was subscribed.
    connected: Vec<(Addr, u32)>,
}

impl Session {
    fn open() -> Result<Session, String> {
        let seq = Seq::open(None, Some(Direction::Capture), false)
            .map_err(failed("opening the ALSA sequencer"))?;
        seq.set_client_name(c"Bitdepth")
            .map_err(failed("naming the sequencer client"))?;
        let port = seq
            .create_simple_port(
                c"Bitdepth Input",
                PortCap::WRITE | PortCap::SUBS_WRITE,
                PortType::MIDI_GENERIC | PortType::APPLICATION,
            )
            .map_err(failed("creating the sequencer port"))?;
        let client = seq
            .client_id()
            .map_err(failed("reading the sequencer client's number"))?;
        let me = Addr { client, port };
        subscribe(&seq, Addr::system_announce(), me)
            .map_err(failed("subscribing to port announcements"))?;
        let decoder = MidiEvent::new(0).map_err(failed("creating the MIDI decoder"))?;
        // Every decoded message carries its status byte.
        decoder.enable_running_status(false);
        let mut connected = Vec::new();
        sync(&seq, me, &mut connected);
        Ok(Session {
            seq,
            me,
            decoder,
            connected,
        })
    }

    /// Reads events until `stop`, pushing MIDI to `sink`.
    fn read(self, mut sink: Sink, stop: &AtomicBool) {
        let Session {
            seq,
            me,
            decoder,
            mut connected,
        } = self;
        let dropped = sink.dropped_counter();
        let mut input = seq.input();
        loop {
            let event = input.event_input();
            if stop.load(Ordering::Acquire) {
                return;
            }
            let time = host_now();
            let mut event = match event {
                Ok(event) => event,
                // The kernel's queue for this client overflowed: events
                // were lost, how many is not said.
                Err(e) if e.errno() == ENOSPC => {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                // Interrupted, or an event of a type the binding does not
                // know (it reports those as ENOTSUP): not MIDI either way.
                Err(e) if [EINTR, ENOTSUP].contains(&e.errno()) => continue,
                // The sequencer is gone.
                Err(_) => return,
            };
            match event.get_type() {
                EventType::PortStart | EventType::PortChange => sync(&seq, me, &mut connected),
                EventType::PortExit => {
                    // Its subscription died with it; a port that has
                    // already taken its address is subscribed afresh.
                    if let Some(gone) = event.get_data::<Addr>() {
                        connected.retain(|(addr, _)| *addr != gone);
                    }
                    sync(&seq, me, &mut connected);
                }
                _ => {
                    // 0: a sender that addressed the port directly,
                    // without a readable port of its own.
                    let sender = event.get_source();
                    let source = connected
                        .iter()
                        .find(|(addr, _)| *addr == sender)
                        .map_or(0, |&(_, id)| id);
                    // Channel and system common messages are at most 3
                    // bytes each, a 14-bit controller event four of them.
                    // What does not decode is not MIDI the parser keeps
                    // (other announcements, SysEx longer than this).
                    let mut bytes = [0u8; 16];
                    let Ok(len) = decoder.decode(&mut bytes, &mut event) else {
                        continue;
                    };
                    // Each event is whole messages: no state to carry.
                    let mut parser = Parser::default();
                    for &byte in &bytes[..len] {
                        parser.feed(byte, |kind| sink.push(Message { source, time, kind }));
                    }
                }
            }
        }
    }
}

/// Subscribes `me` to every readable port not yet connected; forgets
/// departed ones, whose subscriptions the kernel has already removed.
/// A port that will not subscribe is tried again at the next sync.
fn sync(seq: &Seq, me: Addr, connected: &mut Vec<(Addr, u32)>) {
    let present: Vec<(Addr, u32)> = readable(seq)
        .into_iter()
        .map(|(addr, source)| (addr, source.id))
        .collect();
    let held: Vec<(Option<Addr>, u32)> = connected
        .iter()
        .map(|&(addr, id)| (Some(addr), id))
        .collect();
    let plan = hotplug::diff(&present, &held);
    for &n in plan.close.iter().rev() {
        connected.remove(n);
    }
    for (n, id) in plan.open {
        let addr = present[n].0;
        if subscribe(seq, addr, me).is_ok() {
            connected.push((addr, id));
        }
    }
}

/// Routes `sender`'s events to `dest`. Already routed counts as done.
fn subscribe(seq: &Seq, sender: Addr, dest: Addr) -> alsa::Result<()> {
    let sub = PortSubscribe::empty()?;
    sub.set_sender(sender);
    sub.set_dest(dest);
    match seq.subscribe_port(&sub) {
        Err(e) if e.errno() != EBUSY => Err(e),
        _ => Ok(()),
    }
}
