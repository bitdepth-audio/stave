//! A bounded, preallocated single-producer single-consumer ring.
//!
//! `push` and `pop` are wait-free and never allocate; the engine uses it
//! for UI→audio commands and audio→collector retirement.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crossbeam_utils::CachePadded;

struct Inner<T> {
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
    mask: usize,
    /// Count of items ever pushed; written only by the producer.
    head: CachePadded<AtomicUsize>,
    /// Count of items ever popped; written only by the consumer.
    tail: CachePadded<AtomicUsize>,
}

// SAFETY: a slot is touched by exactly one side at a time — the producer
// writes slots in [tail+cap..) ∖ [tail..head), the consumer reads
// [tail..head) — and ownership moves with Release/Acquire on head/tail.
unsafe impl<T: Send> Sync for Inner<T> {}

impl<T> Drop for Inner<T> {
    fn drop(&mut self) {
        let (mut t, h) = (*self.tail.get_mut(), *self.head.get_mut());
        while t != h {
            // SAFETY: slots in [tail, head) hold initialised items, and we
            // have exclusive access in drop.
            unsafe { self.slots[t & self.mask].get_mut().assume_init_drop() };
            t = t.wrapping_add(1);
        }
    }
}

/// The sending half of a ring.
pub struct Producer<T> {
    inner: Arc<Inner<T>>,
}

/// The receiving half of a ring.
pub struct Consumer<T> {
    inner: Arc<Inner<T>>,
}

/// A ring holding at least `capacity` items (rounded up to a power of two).
pub fn ring<T: Send>(capacity: usize) -> (Producer<T>, Consumer<T>) {
    let cap = capacity.max(1).next_power_of_two();
    let slots = (0..cap)
        .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
        .collect();
    let inner = Arc::new(Inner {
        slots,
        mask: cap - 1,
        head: CachePadded::new(AtomicUsize::new(0)),
        tail: CachePadded::new(AtomicUsize::new(0)),
    });
    (
        Producer {
            inner: inner.clone(),
        },
        Consumer { inner },
    )
}

impl<T: Send> Producer<T> {
    /// Push `value`, or hand it back if the ring is full.
    pub fn push(&mut self, value: T) -> Result<(), T> {
        let i = &*self.inner;
        let h = i.head.load(Ordering::Relaxed);
        let t = i.tail.load(Ordering::Acquire);
        if h.wrapping_sub(t) > i.mask {
            return Err(value);
        }
        // SAFETY: slot h is outside [tail, head), so the consumer does not
        // touch it until the Release store below publishes it.
        unsafe { (*i.slots[h & i.mask].get()).write(value) };
        i.head.store(h.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// Slots the sole producer can fill without waiting for the consumer.
    pub fn remaining(&self) -> usize {
        let i = &*self.inner;
        let occupied = i
            .head
            .load(Ordering::Relaxed)
            .wrapping_sub(i.tail.load(Ordering::Acquire));
        i.slots.len() - occupied
    }

    /// Whether a push would fail right now.
    pub fn is_full(&self) -> bool {
        self.remaining() == 0
    }
}

impl<T: Send> Consumer<T> {
    /// Pop the oldest item, if any.
    pub fn pop(&mut self) -> Option<T> {
        let i = &*self.inner;
        let t = i.tail.load(Ordering::Relaxed);
        let h = i.head.load(Ordering::Acquire);
        if t == h {
            return None;
        }
        // SAFETY: slot t is in [tail, head): initialised by the producer
        // (Acquire on head) and not reused until the Release below.
        let v = unsafe { (*i.slots[t & i.mask].get()).assume_init_read() };
        i.tail.store(t.wrapping_add(1), Ordering::Release);
        Some(v)
    }

    /// Whether the ring is empty right now.
    pub fn is_empty(&self) -> bool {
        let i = &*self.inner;
        i.tail.load(Ordering::Relaxed) == i.head.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::ring;
    use std::sync::Arc;

    #[test]
    fn fifo_and_full() {
        let (mut p, mut c) = ring::<u32>(4);
        assert_eq!(p.remaining(), 4);
        for i in 0..4 {
            p.push(i).unwrap();
        }
        assert!(p.is_full());
        assert_eq!(p.remaining(), 0);
        assert_eq!(p.push(9), Err(9));
        assert_eq!(c.pop(), Some(0));
        assert_eq!(p.remaining(), 1);
        p.push(4).unwrap();
        assert_eq!(
            (1..5).map(|_| c.pop().unwrap()).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        assert!(c.pop().is_none());
    }

    #[test]
    fn drops_leftovers() {
        let item = Arc::new(());
        let (mut p, c) = ring(8);
        p.push(item.clone()).unwrap();
        p.push(item.clone()).unwrap();
        drop((p, c));
        assert_eq!(Arc::strong_count(&item), 1);
    }

    #[test]
    fn threads_keep_order() {
        let (mut p, mut c) = ring::<u64>(64);
        let t = std::thread::spawn(move || {
            for i in 0..100_000u64 {
                let mut v = i;
                while let Err(back) = p.push(v) {
                    v = back;
                    std::hint::spin_loop();
                }
            }
        });
        let mut next = 0;
        while next < 100_000 {
            if let Some(v) = c.pop() {
                assert_eq!(v, next);
                next += 1;
            }
        }
        t.join().unwrap();
    }
}
