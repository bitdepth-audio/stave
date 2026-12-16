//! [`Input`]: one sequencer client and input port subscribed to every
//! wanted readable port, read on a thread of its own.
//!
//! The thread sleeps in `poll` on the client's descriptors and on one
//! more, which hangs up when the [`Input`] is dropped: that is the one
//! way it is stopped, and it needs nothing from the sequencer.
//!
//! Hot-plug: the port is also subscribed to the kernel's announce port,
//! so a port starting or exiting arrives as an event on the same thread,
//! which then subscribes to what appeared and forgets what left
//! ([`hotplug::diff`]).
//!
//! Time: an event is stamped when the read thread takes it. The kernel
//! can stamp at delivery instead, but only against a running queue, whose
//! timer then ticks for as long as the input is open.

use std::ffi::CString;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;

use alsa::poll::{poll, pollfd, Descriptors, Flags};
use alsa::seq::{Addr, EventType, MidiEvent, PortCap, PortSubscribe, PortType, Seq};
use alsa::Direction;
use libc::{EAGAIN, EBUSY, EINTR, ENOSPC, ENOTSUP};

use super::decode::{decoder, messages};
use super::failed;
use super::ports::readable;
use crate::clock::host_now;
use crate::hotplug;
use crate::port::{Deliver, Port, Wanted};
use crate::registry::Sources;
use crate::source_state::SourceState;
use crate::worker;

/// Live MIDI input from every wanted port. Dropping it closes the
/// client, after which nothing more is delivered.
pub(crate) struct Input {
    /// Dropped to stop the thread: the other end, which the thread
    /// polls, then reads as hung up.
    stop: Option<UnixStream>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    /// Creates the client `client` and its port, subscribes to every
    /// wanted port there is, and follows hot-plug from then on.
    pub(crate) fn open(
        client: &str,
        wanted: Wanted,
        port: Port<Deliver>,
        sources: Arc<Sources>,
    ) -> Result<Input, String> {
        let client = CString::new(client).map_err(|e| format!("client name: {e}"))?;
        let (stop, stopped) =
            UnixStream::pair().map_err(|e| format!("creating the MIDI thread's stop: {e}"))?;
        let (opened, ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("stave-midi".into())
            // The client lives and dies here: its handle is not `Sync`
            // and its decoder not `Send`.
            .spawn(move || match Session::open(&client, wanted, sources) {
                Ok(session) => {
                    let _ = opened.send(Ok(()));
                    session.read(port, &stopped);
                }
                Err(e) => {
                    let _ = opened.send(Err(e));
                }
            })
            .map_err(|e| format!("spawning the MIDI thread: {e}"))?;
        ready
            .recv()
            .map_err(|_| "the MIDI thread exited during setup".to_string())??;
        Ok(Input {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            worker::join(thread);
        }
    }
}

/// The client, its port, and the ports subscribed to it.
struct Session {
    seq: Seq,
    me: Addr,
    wanted: Wanted,
    /// Sequencer events back to MIDI bytes, for the shared parser.
    decoder: MidiEvent,
    /// Each subscribed port and its source's reading (the ID its
    /// messages carry is fixed when it was subscribed).
    connected: Vec<(Addr, Arc<SourceState>)>,
    /// The input's sources, which `connected` comes from.
    sources: Arc<Sources>,
    /// The reading of what a sender with no readable port of its own
    /// addresses to the port directly: source 0.
    direct: SourceState,
}

impl Session {
    fn open(client: &CString, wanted: Wanted, sources: Arc<Sources>) -> Result<Session, String> {
        // Non-blocking: the read thread sleeps in `poll`, not in a read.
        let seq = Seq::open(None, Some(Direction::Capture), true)
            .map_err(failed("opening the ALSA sequencer"))?;
        seq.set_client_name(client)
            .map_err(failed("naming the sequencer client"))?;
        let port_name = CString::new(format!("{} Input", client.to_string_lossy()))
            .map_err(|e| format!("port name: {e}"))?;
        let port = seq
            .create_simple_port(
                &port_name,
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
        let decoder = decoder()?;
        let mut connected = Vec::new();
        sync(&seq, me, &wanted, &sources, &mut connected);
        Ok(Session {
            seq,
            me,
            wanted,
            decoder,
            connected,
            sources,
            direct: SourceState::new(0, 0),
        })
    }

    /// Reads events until `stopped` hangs up, pushing MIDI to `port`:
    /// this thread is its only caller, so it never waits for it.
    fn read(self, port: Port<Deliver>, stopped: &UnixStream) {
        let Session {
            seq,
            me,
            wanted,
            decoder,
            mut connected,
            sources,
            direct,
        } = self;
        let Ok(mut fds) = (&seq, Some(Direction::Capture)).get() else {
            return;
        };
        fds.push(readable_or_hung_up(stopped));
        let mut input = seq.input();
        while wait(&mut fds) == Woke::Input {
            // Everything that has arrived: the descriptors only wake
            // for what the kernel still holds.
            loop {
                let subscriber = Subscriber {
                    seq: &seq,
                    me,
                    wanted: &wanted,
                    sources: &sources,
                };
                let readings = Readings {
                    connected: &mut connected,
                    direct: &direct,
                };
                match take(&mut input, &port, &decoder, &subscriber, readings) {
                    Took::Event => {}
                    Took::Nothing => break,
                    Took::Failure => return,
                }
            }
        }
    }
}

/// Why a [`wait`] ended.
#[derive(Debug, PartialEq, Eq)]
enum Woke {
    /// A descriptor other than the last is ready.
    Input,
    /// The last descriptor is ready (it hung up), or polling failed:
    /// either way the thread is done.
    Stop,
}

/// The entry that wakes a poll when `stream` has data or its other end
/// is dropped.
fn readable_or_hung_up(stream: &UnixStream) -> pollfd {
    pollfd {
        fd: stream.as_raw_fd(),
        events: Flags::IN.bits(),
        revents: 0,
    }
}

/// Sleeps until one of `fds` is ready. The last is the stop, which
/// wins over input that arrived with it.
fn wait(fds: &mut [pollfd]) -> Woke {
    loop {
        match poll(fds, -1) {
            Ok(_) => {}
            Err(e) if e.errno() == EINTR => continue,
            Err(_) => return Woke::Stop,
        }
        return match fds.last() {
            Some(stop) if stop.revents == 0 => Woke::Input,
            _ => Woke::Stop,
        };
    }
}

/// What a [`take`] found.
enum Took {
    /// An event, acted on (or lost, and counted); there may be more.
    Event,
    /// No event is waiting.
    Nothing,
    /// The sequencer is gone.
    Failure,
}

/// What subscribing takes: the client, its port's address, which
/// ports it wants, and the input's sources.
struct Subscriber<'a> {
    seq: &'a Seq,
    me: Addr,
    wanted: &'a Wanted,
    sources: &'a Sources,
}

/// The subscribed ports' readings, and the one for direct senders.
struct Readings<'a> {
    connected: &'a mut Vec<(Addr, Arc<SourceState>)>,
    direct: &'a SourceState,
}

/// Takes one event from the sequencer, without waiting, and acts on it.
fn take(
    input: &mut alsa::seq::Input,
    port: &Port<Deliver>,
    decoder: &MidiEvent,
    subscriber: &Subscriber,
    readings: Readings,
) -> Took {
    let Subscriber {
        seq,
        me,
        wanted,
        sources,
    } = *subscriber;
    let Readings { connected, direct } = readings;
    let event = input.event_input();
    let time = host_now();
    let mut event = match event {
        Ok(event) => event,
        Err(e) => {
            return match e.errno() {
                // The kernel's queue for this client overflowed: events
                // were lost, how many is not said.
                ENOSPC => {
                    port.lose();
                    Took::Event
                }
                // Interrupted, or an event of a type the binding does not
                // know (it reports those as ENOTSUP): not MIDI either way.
                EINTR | ENOTSUP => Took::Event,
                EAGAIN => Took::Nothing,
                _ => Took::Failure,
            };
        }
    };
    match event.get_type() {
        EventType::PortStart | EventType::PortChange => sync(seq, me, wanted, sources, connected),
        EventType::PortExit => {
            // Its subscription died with it; a port that has
            // already taken its address is subscribed afresh.
            if let Some(gone) = event.get_data::<Addr>() {
                connected.retain(|(addr, state)| {
                    let left = *addr == gone;
                    if left {
                        sources.disconnect(state.id());
                    }
                    !left
                });
            }
            sync(seq, me, wanted, sources, connected);
        }
        _ => {
            let source = source_of(connected, event.get_source()).unwrap_or(direct);
            port.with(0, |deliver| {
                let mut delivered = false;
                messages(decoder, &mut event, |message| {
                    delivered |= source.message(deliver, time, message);
                });
                delivered
            });
        }
    }
    Took::Event
}

/// The reading of messages from `sender`; `None` for a sender that
/// addressed the port directly, without a readable port of its own.
fn source_of(connected: &[(Addr, Arc<SourceState>)], sender: Addr) -> Option<&SourceState> {
    connected
        .iter()
        .find(|(addr, _)| *addr == sender)
        .map(|(_, state)| &**state)
}

/// Subscribes `me` to every wanted readable port not yet connected;
/// forgets departed ones, whose subscriptions the kernel has already
/// removed. A port that will not subscribe is tried again at the next
/// sync.
fn sync(
    seq: &Seq,
    me: Addr,
    wanted: &Wanted,
    sources: &Sources,
    connected: &mut Vec<(Addr, Arc<SourceState>)>,
) {
    let present: Vec<(Addr, u32)> = readable(seq)
        .into_iter()
        .filter(|(_, source)| wanted(source))
        .map(|(addr, source)| (addr, source.id))
        .collect();
    let held: Vec<(Option<Addr>, u32)> = connected
        .iter()
        .map(|(addr, state)| (Some(*addr), state.id()))
        .collect();
    let plan = hotplug::diff(&present, &held);
    for &n in plan.close.iter().rev() {
        sources.disconnect(connected.remove(n).1.id());
    }
    for (n, id) in plan.open {
        let addr = present[n].0;
        if subscribe(seq, addr, me).is_ok() {
            connected.push((addr, sources.connect(id)));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the sequencer's descriptor and the stop's, with
    /// the ends a test writes to or drops.
    fn descriptors() -> ([pollfd; 2], UnixStream, UnixStream, [UnixStream; 2]) {
        let (sender, sequencer) = UnixStream::pair().unwrap();
        let (stop, stopped) = UnixStream::pair().unwrap();
        let fds = [
            readable_or_hung_up(&sequencer),
            readable_or_hung_up(&stopped),
        ];
        (fds, sender, stop, [sequencer, stopped])
    }

    #[test]
    fn a_wait_ends_for_input_and_leaves_the_stop_alone() {
        use std::io::Write;
        let (mut fds, mut sender, _stop, _polled) = descriptors();
        sender.write_all(&[1]).unwrap();
        assert_eq!(wait(&mut fds), Woke::Input);
        // Still unread: the next wait ends for it again.
        assert_eq!(wait(&mut fds), Woke::Input);
    }

    #[test]
    fn dropping_the_stop_ends_a_wait_that_is_already_sleeping() {
        let (mut fds, _sender, stop, _polled) = descriptors();
        let waiter = std::thread::spawn(move || wait(&mut fds));
        // No input ever comes: only the drop can end the wait.
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!waiter.is_finished());
        drop(stop);
        assert_eq!(waiter.join().unwrap(), Woke::Stop);
    }

    #[test]
    fn the_stop_wins_over_input_that_came_with_it() {
        use std::io::Write;
        let (mut fds, mut sender, stop, _polled) = descriptors();
        sender.write_all(&[1]).unwrap();
        drop(stop);
        assert_eq!(wait(&mut fds), Woke::Stop);
    }

    #[test]
    fn messages_carry_the_id_their_port_was_subscribed_under() {
        let port = |client, port| Addr { client, port };
        let state = |id| Arc::new(SourceState::new(id, 0));
        let connected = [
            (port(20, 0), state(7)),
            (port(20, 1), state(8)),
            (port(24, 0), state(9)),
        ];
        let id = |sender| source_of(&connected, sender).map(SourceState::id);
        assert_eq!(id(port(20, 1)), Some(8));
        assert_eq!(id(port(24, 0)), Some(9));
        // A client that sends to the port without being subscribed.
        assert_eq!(id(port(130, 0)), None);
        assert!(source_of(&[], port(20, 0)).is_none());
    }
}
