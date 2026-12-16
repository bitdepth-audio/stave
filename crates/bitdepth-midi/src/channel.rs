//! The input → consumer message channel: an SPSC ring, a count of
//! messages lost on the way, and a wake for a consumer that sleeps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;

use bitdepth_engine::ring::{ring, Consumer, Producer};
use stave_midi::Lost;

use crate::message::Message;

/// Messages the ring holds; at 60 Hz draining that is ~245k messages/s
/// before anything drops, far above a DIN cable's ~1k/s.
const CAPACITY: usize = 4096;

/// The producing half, which the input's delivery callback owns: its
/// calls never overlap, as the single-producer ring requires.
pub(crate) struct Sink {
    ring: Producer<Message>,
    full: Arc<AtomicU64>,
}

/// The consuming half before its input is open.
pub(crate) struct Unconnected {
    ring: Consumer<Message>,
    full: Arc<AtomicU64>,
    wake: Arc<OnceLock<Thread>>,
}

/// The consuming half of [`crate::Input`]'s channel.
pub struct Receiver {
    ring: Consumer<Message>,
    /// Messages that found the ring full.
    full: Arc<AtomicU64>,
    /// What the input lost before the ring.
    lost: Lost,
    wake: Arc<OnceLock<Thread>>,
}

/// A sink and the receiver it feeds, which is complete once the input
/// the sink goes to is open.
pub(crate) fn channel() -> (Sink, Unconnected) {
    let (p, c) = ring(CAPACITY);
    let full = Arc::new(AtomicU64::new(0));
    let sink = Sink {
        ring: p,
        full: full.clone(),
    };
    let unconnected = Unconnected {
        ring: c,
        full,
        wake: Arc::new(OnceLock::new()),
    };
    (sink, unconnected)
}

impl Sink {
    /// Publishes `m`, or counts it lost when the ring is full.
    pub(crate) fn push(&mut self, m: Message) {
        if self.ring.push(m).is_err() {
            self.full.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Unconnected {
    /// Wakes the receiver's registered consumer, if it has one: what the
    /// input calls after it delivered, once the sink is free for the
    /// next callback.
    pub(crate) fn waker(&self) -> impl Fn() + Send + Sync + 'static {
        let wake = self.wake.clone();
        move || {
            if let Some(thread) = wake.get() {
                thread.unpark();
            }
        }
    }

    /// The receiver, counting `lost` among its losses.
    pub(crate) fn receiver(self, lost: Lost) -> Receiver {
        Receiver {
            ring: self.ring,
            full: self.full,
            lost,
            wake: self.wake,
        }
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
    /// - Windows: a message whose callback could not take its turn
    ///   after another device's within its spin limit;
    /// - Linux: an overflow of the kernel's queue for the input, however
    ///   many events it cost.
    pub fn dropped(&self) -> u64 {
        self.full.load(Ordering::Relaxed) + self.lost.count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Kind;

    fn message(time: u64) -> Message {
        Message {
            source: 1,
            time,
            kind: Kind::Other {
                status: 0xF6,
                data: [0; 2],
            },
        }
    }

    #[test]
    fn the_waker_wakes_the_registered_consumer() {
        use std::{sync::mpsc, thread, time::Duration};
        let (mut sink, unconnected) = channel();
        let wake = unconnected.waker();
        let mut rx = unconnected.receiver(Lost::default());
        let (ready, registered) = mpsc::channel();
        let (done, received) = mpsc::channel();
        let consumer = thread::spawn(move || {
            rx.wake_on_input(thread::current());
            ready.send(()).unwrap();
            thread::park_timeout(Duration::from_secs(3));
            rx.drain(|m| done.send(m.time).unwrap());
        });
        registered.recv().unwrap();
        sink.push(message(42));
        wake();
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), 42);
        consumer.join().unwrap();
    }

    #[test]
    fn a_waker_with_no_consumer_registered_does_nothing() {
        let (_sink, unconnected) = channel();
        (unconnected.waker())();
    }

    #[test]
    fn drains_in_order_and_counts_overflow() {
        let (mut s, unconnected) = channel();
        let mut r = unconnected.receiver(Lost::default());
        for t in 0..CAPACITY as u64 + 3 {
            s.push(message(t));
        }
        let mut times = Vec::new();
        r.drain(|m| times.push(m.time));
        assert_eq!(times, (0..CAPACITY as u64).collect::<Vec<_>>());
        assert_eq!(r.dropped(), 3);
    }
}
