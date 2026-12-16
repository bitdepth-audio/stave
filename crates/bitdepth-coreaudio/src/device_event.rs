//! Device notifications: what changed, and the lock-free queue the
//! backend's notification threads post them into for the app to poll.

use crate::device_info::DeviceId;
use crossbeam_queue::ArrayQueue;
use std::sync::atomic::{AtomicU64, Ordering};

/// Something about the system's audio devices changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeviceEvent {
    /// A device appeared or disappeared (rescan with [`crate::devices`]).
    DevicesChanged,
    /// The system default input device changed.
    DefaultInputChanged,
    /// The system default output device changed.
    DefaultOutputChanged,
    /// A device a stream runs on died (unplugged, powered off, or an
    /// aggregate's sub-device went away). The stream now plays silence.
    DeviceLost(DeviceId),
    /// A device a stream runs on moved to a nominal rate other than the
    /// stream's (changed by another app or Audio MIDI Setup). macOS
    /// only: on Windows and Linux a rate changed elsewhere is not seen.
    RateChanged { device: DeviceId, rate: f64 },
}

/// How many events a queue holds before it drops new ones.
const CAPACITY: usize = 256;

/// A bounded, lock-free queue of [`DeviceEvent`]s. Notification threads
/// (the HAL's listeners, the hosts' watcher and stream threads) push; the owner pops from any thread. Never blocks either side.
pub(crate) struct EventQueue {
    queue: ArrayQueue<DeviceEvent>,
    dropped: AtomicU64,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self {
            queue: ArrayQueue::new(CAPACITY),
            dropped: AtomicU64::new(0),
        }
    }
}

impl EventQueue {
    /// Queue `e`, or count it as dropped if the queue is full.
    pub(crate) fn push(&self, e: DeviceEvent) {
        if self.queue.push(e).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The oldest queued event.
    pub(crate) fn pop(&self) -> Option<DeviceEvent> {
        self.queue.pop()
    }

    /// Events dropped because nobody polled in time.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn fifo_and_counts_overflow() {
        let q = EventQueue::default();
        q.push(DeviceEvent::DevicesChanged);
        q.push(DeviceEvent::DeviceLost(DeviceId(7)));
        assert_eq!(q.pop(), Some(DeviceEvent::DevicesChanged));
        assert_eq!(q.pop(), Some(DeviceEvent::DeviceLost(DeviceId(7))));
        assert_eq!(q.pop(), None);
        for _ in 0..CAPACITY + 3 {
            q.push(DeviceEvent::DefaultOutputChanged);
        }
        assert_eq!(q.dropped(), 3);
        assert_eq!(std::iter::from_fn(|| q.pop()).count(), CAPACITY);
    }

    #[test]
    fn several_producers_one_poller() {
        let q = Arc::new(EventQueue::default());
        let producers: Vec<_> = (0..4)
            .map(|t| {
                let q = q.clone();
                std::thread::spawn(move || {
                    for i in 0..1000u32 {
                        let mut e = DeviceEvent::DeviceLost(DeviceId(t * 1000 + i));
                        // Retry until the poller makes room: nothing is lost.
                        while let Err(back) = q.queue.push(e) {
                            e = back;
                            std::hint::spin_loop();
                        }
                    }
                })
            })
            .collect();
        let mut seen = vec![false; 4000];
        let mut n = 0;
        while n < 4000 {
            if let Some(DeviceEvent::DeviceLost(DeviceId(id))) = q.pop() {
                assert!(!seen[id as usize]);
                seen[id as usize] = true;
                n += 1;
            }
        }
        producers.into_iter().for_each(|p| p.join().unwrap());
    }
}
