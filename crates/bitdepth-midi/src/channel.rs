//! The backend → consumer message channel: an SPSC ring behind the
//! [`Port`] the backend's callbacks share, plus a count of messages
//! lost on the way and a wake for a consumer that sleeps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;

use bitdepth_engine::ring::{ring, Consumer, Producer};

use crate::message::Message;
use crate::port::Port;

/// Messages the ring holds; at 60 Hz draining that is ~245k messages/s
/// before anything drops, far above a DIN cable's ~1k/s.
const CAPACITY: usize = 4096;

/// The producing half, which the backend reaches through its [`Port`].
pub(crate) struct Sink {
    ring: Producer<Message>,
    dropped: Arc<AtomicU64>,
}

/// The consuming half of [`crate::Input`]'s channel.
pub struct Receiver {
    ring: Consumer<Message>,
    dropped: Arc<AtomicU64>,
    wake: Arc<OnceLock<Thread>>,
}

/// A connected port and receiver. The port wakes the receiver's
/// registered consumer after a call that pushed, once the sink is free
/// for the next callback.
pub(crate) fn channel() -> (Port<Sink>, Receiver) {
    let (p, c) = ring(CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let wake: Arc<OnceLock<Thread>> = Arc::new(OnceLock::new());
    let sink = Sink {
        ring: p,
        dropped: dropped.clone(),
    };
    let consumer = wake.clone();
    let port = Port::new(sink, dropped.clone(), move || {
        if let Some(thread) = consumer.get() {
            thread.unpark();
        }
    });
    let receiver = Receiver {
        ring: c,
        dropped,
        wake,
    };
    (port, receiver)
}

impl Sink {
    /// Publishes `m` and returns true, or counts it lost when the ring
    /// is full.
    pub(crate) fn push(&mut self, m: Message) -> bool {
        let pushed = self.ring.push(m).is_ok();
        if !pushed {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        pushed
    }
}

impl Receiver {
    /// Register the consumer before its first drain. An unpark token survives
    /// the race between draining the ring and going to sleep.
    pub fn wake_on_input(&self, thread: Thread) {
        let _ = self.wake.set(thread);
    }

    /// Calls `f` with every message received since the last drain, oldest
    /// first. Meant for the main thread, once per UI frame.
    pub fn drain(&mut self, mut f: impl FnMut(Message)) {
        while let Some(m) = self.ring.pop() {
            f(m);
        }
    }

    /// Losses so far. Each of these counts one:
    /// - a message that found the ring full (the receiver was not
    ///   drained for a long time);
    /// - macOS: a packet list whose read callback was re-entered;
    /// - Windows: a message whose callback could not get the ring from
    ///   another device's within its spin limit;
    /// - Linux: an overflow of the kernel's queue for the input, however
    ///   many events it cost.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Kind;

    #[test]
    fn input_wakes_the_registered_consumer() {
        use std::{sync::mpsc, thread, time::Duration};
        let (port, mut rx) = channel();
        let (ready, registered) = mpsc::channel();
        let (done, received) = mpsc::channel();
        let consumer = thread::spawn(move || {
            rx.wake_on_input(thread::current());
            ready.send(()).unwrap();
            thread::park_timeout(Duration::from_secs(3));
            rx.drain(|m| done.send(m.time).unwrap());
        });
        registered.recv().unwrap();
        port.with(0, |sink| {
            sink.push(Message {
                source: 1,
                time: 42,
                kind: Kind::Other {
                    status: 0xf6,
                    data: [0; 2],
                },
            })
        });
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), 42);
        consumer.join().unwrap();
    }

    #[test]
    fn drains_in_order_and_counts_overflow() {
        let (port, mut r) = channel();
        let m = |t| Message {
            source: 1,
            time: t,
            kind: Kind::Other {
                status: 0xF6,
                data: [0; 2],
            },
        };
        port.with(0, |sink| {
            let pushed = (0..CAPACITY as u64 + 3)
                .filter(|&t| sink.push(m(t)))
                .count();
            assert_eq!(pushed, CAPACITY);
            true
        });
        let mut times = Vec::new();
        r.drain(|m| times.push(m.time));
        assert_eq!(times, (0..CAPACITY as u64).collect::<Vec<_>>());
        assert_eq!(r.dropped(), 3);
    }
}
