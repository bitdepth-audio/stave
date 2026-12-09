//! The bridge between a capture stream and the render callback: a
//! single-producer single-consumer ring of samples. Neither side locks,
//! allocates or waits.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

/// Samples as bits in atomics, so both ends are safe code. `head` and
/// `tail` count samples written and read since the start, wrapping at
/// `usize::MAX`. The slot of count `n` is `n & mask`: the capacity is a
/// power of two, so slots stay in order across that wrap.
struct Ring {
    slots: Box<[AtomicU32]>,
    /// `slots.len() - 1`.
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

/// The writing end (the capture callback).
pub(crate) struct Producer(Arc<Ring>);

/// The reading end (the render callback).
pub(crate) struct Consumer(Arc<Ring>);

/// A ring holding at least `capacity` samples (the next power of two).
pub(crate) fn ring(capacity: usize) -> (Producer, Consumer) {
    ring_from(capacity, 0)
}

/// [`ring`] whose counts start at `start`.
fn ring_from(capacity: usize, start: usize) -> (Producer, Consumer) {
    let slots = capacity.max(1).next_power_of_two();
    let ring = Arc::new(Ring {
        slots: (0..slots).map(|_| AtomicU32::new(0)).collect(),
        mask: slots - 1,
        head: AtomicUsize::new(start),
        tail: AtomicUsize::new(start),
    });
    (Producer(ring.clone()), Consumer(ring))
}

impl Ring {
    fn len(&self) -> usize {
        self.head
            .load(Ordering::Acquire)
            .wrapping_sub(self.tail.load(Ordering::Acquire))
    }
}

impl Producer {
    /// Samples that fit right now.
    pub(crate) fn free(&self) -> usize {
        self.0.slots.len() - self.0.len()
    }

    /// Write every sample of `samples`. The caller checked [`Self::free`];
    /// samples past it are dropped.
    pub(crate) fn push(&mut self, samples: impl Iterator<Item = f32>) {
        let ring = &*self.0;
        let head = ring.head.load(Ordering::Relaxed);
        let mut n = 0;
        for s in samples.take(self.free()) {
            ring.slots[head.wrapping_add(n) & ring.mask].store(s.to_bits(), Ordering::Relaxed);
            n += 1;
        }
        ring.head.store(head.wrapping_add(n), Ordering::Release);
    }
}

impl Consumer {
    /// Samples waiting to be read.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Discard the oldest `n` samples (clamped to what is waiting).
    pub(crate) fn skip(&mut self, n: usize) {
        let tail = self.0.tail.load(Ordering::Relaxed);
        self.0
            .tail
            .store(tail.wrapping_add(n.min(self.len())), Ordering::Release);
    }

    /// Hand the oldest `n` samples (clamped to what is waiting) to `sink`
    /// in order, with each one's index.
    pub(crate) fn pop(&mut self, n: usize, mut sink: impl FnMut(usize, f32)) {
        let ring = &*self.0;
        let n = n.min(self.len());
        let tail = ring.tail.load(Ordering::Relaxed);
        for i in 0..n {
            let bits = ring.slots[tail.wrapping_add(i) & ring.mask].load(Ordering::Relaxed);
            sink(i, f32::from_bits(bits));
        }
        ring.tail.store(tail.wrapping_add(n), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_wraps_and_clamps() {
        let (mut tx, mut rx) = ring(4);
        tx.push([1.0, 2.0, 3.0].into_iter());
        assert_eq!((tx.free(), rx.len()), (1, 3));
        let mut got = Vec::new();
        rx.pop(2, |_, s| got.push(s));
        // Wraps past the end; the fifth sample does not fit and is dropped.
        tx.push([4.0, 5.0, 6.0, 7.0].into_iter());
        assert_eq!(tx.free(), 0);
        rx.skip(1);
        rx.pop(99, |i, s| got.push(s + i as f32 * 100.0));
        assert_eq!(got, [1.0, 2.0, 4.0, 105.0, 206.0]);
        assert_eq!(rx.len(), 0);
    }

    #[test]
    fn capacity_is_the_next_power_of_two() {
        // Six channels' worth is not a power of two.
        assert_eq!(ring(6).0.free(), 8);
        assert_eq!(ring(8).0.free(), 8);
        assert_eq!(ring(0).0.free(), 1);
    }

    #[test]
    fn order_holds_where_the_counts_wrap() {
        // Three samples before the counts pass `usize::MAX`.
        let (mut tx, mut rx) = ring_from(6, usize::MAX - 2);
        let mut got = Vec::new();
        for round in 0..4 {
            let base = round as f32 * 10.0;
            tx.push((0..5).map(|i| base + i as f32));
            assert_eq!(rx.len(), 5);
            rx.pop(5, |_, s| got.push(s));
            assert_eq!((rx.len(), tx.free()), (0, 8));
        }
        let expected: Vec<f32> = (0..4)
            .flat_map(|round| (0..5).map(move |i| round as f32 * 10.0 + i as f32))
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn one_writer_one_reader_lose_nothing() {
        const N: usize = 200_000;
        let (mut tx, mut rx) = ring(64);
        let writer = std::thread::spawn(move || {
            let mut next = 0;
            while next < N {
                let n = tx.free().min(N - next);
                tx.push((next..next + n).map(|v| v as f32));
                next += n;
                std::hint::spin_loop();
            }
        });
        let mut expected = 0;
        while expected < N {
            rx.pop(17, |_, s| {
                assert_eq!(s, expected as f32);
                expected += 1;
            });
            std::hint::spin_loop();
        }
        writer.join().unwrap();
    }
}
