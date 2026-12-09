//! The read-thread → main-thread message channel: an SPSC ring plus a
//! count of messages dropped because it was full.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;

use bitdepth_engine::ring::{ring, Consumer, Producer};

use crate::message::Message;

/// Messages the ring holds; at 60 Hz draining that is ~245k messages/s
/// before anything drops, far above a DIN cable's ~1k/s.
const CAPACITY: usize = 4096;

/// The producing half, owned by the backend's read callback or thread.
pub(crate) struct Sink {
    ring: Producer<Message>,
    dropped: Arc<AtomicU64>,
    wake: Arc<OnceLock<Thread>>,
}

/// The consuming half of [`crate::Input`]'s channel.
pub struct Receiver {
    ring: Consumer<Message>,
    dropped: Arc<AtomicU64>,
    wake: Arc<OnceLock<Thread>>,
}

/// A connected sink and receiver.
pub(crate) fn channel() -> (Sink, Receiver) {
    let (p, c) = ring(CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let wake = Arc::new(OnceLock::new());
    (
        Sink {
            ring: p,
            dropped: dropped.clone(),
            wake: wake.clone(),
        },
        Receiver {
            ring: c,
            dropped,
            wake,
        },
    )
}

impl Sink {
    /// Publish first, then signal an optional sleeping consumer.
    pub(crate) fn push(&mut self, m: Message) {
        if self.ring.push(m).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        } else if let Some(thread) = self.wake.get() {
            thread.unpark();
        }
    }

    /// The shared dropped-message counter, for losses outside `push`.
    pub(crate) fn dropped_counter(&self) -> Arc<AtomicU64> {
        self.dropped.clone()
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

    /// Messages lost so far because the ring was full (the receiver was
    /// not drained for a long time) or the read callback was re-entered.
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
        let (mut sink, mut rx) = channel();
        let (ready, registered) = mpsc::channel();
        let (done, received) = mpsc::channel();
        let consumer = thread::spawn(move || {
            rx.wake_on_input(thread::current());
            ready.send(()).unwrap();
            thread::park_timeout(Duration::from_secs(3));
            rx.drain(|m| done.send(m.time).unwrap());
        });
        registered.recv().unwrap();
        sink.push(Message {
            source: 1,
            time: 42,
            kind: Kind::Other {
                status: 0xf6,
                data: [0; 2],
            },
        });
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), 42);
        consumer.join().unwrap();
    }

    #[test]
    fn drains_in_order_and_counts_overflow() {
        let (mut s, mut r) = channel();
        let m = |t| Message {
            source: 1,
            time: t,
            kind: Kind::Other {
                status: 0xF6,
                data: [0; 2],
            },
        };
        for t in 0..CAPACITY as u64 + 3 {
            s.push(m(t));
        }
        let mut times = Vec::new();
        r.drain(|m| times.push(m.time));
        assert_eq!(times, (0..CAPACITY as u64).collect::<Vec<_>>());
        assert_eq!(r.dropped(), 3);
    }
}
