//! A lock-free triple buffer: one writer replaces a whole value, one
//! reader takes the newest.
//!
//! Three slots. At any moment the writer owns one, the reader owns one
//! and the third is the "back" slot, whose index lives in one atomic byte
//! together with a `FRESH` bit. Publishing swaps the writer's slot into
//! the back position with `FRESH` set and takes the old back slot as its
//! next one. The reader, when `FRESH` is set, swaps its slot into the back
//! position and takes the newest value.
//!
//! Each side touches only the slot it owns, and ownership only moves by
//! one atomic swap, so neither side ever waits for the other (both are
//! wait-free) and the reader never sees a value being written. Nothing
//! overflows: a value the reader never took is replaced by the next one.
//! Neither end allocates or frees: a value the reader gives up goes back
//! to the writer, which drops it when it next fills that slot.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// Low bits of `back`: the index of the back slot.
const INDEX: u8 = 0b011;
/// High bit of `back`: the back slot holds a value the reader has not taken.
const FRESH: u8 = 0b100;

/// State shared by the two ends.
struct Shared<T> {
    slots: [UnsafeCell<T>; 3],
    back: AtomicU8,
}

// SAFETY: each slot is accessed only by the end that owns it (the
// writer's `write` index, the reader's `read` index), and ownership moves
// only through `back.swap(.., AcqRel)`, which orders every access to a
// slot before the swap that hands it over against every access after the
// swap that takes it. A slot's value therefore moves between the two
// threads but is never shared by them: `T: Send` is enough.
unsafe impl<T: Send> Sync for Shared<T> {}

/// The writer end: fills its own slot and swaps it into the back position.
pub struct WriteEnd<T> {
    shared: Arc<Shared<T>>,
    write: u8,
}

/// The reader end: takes the back slot when it is fresh and reads its own.
pub struct ReadEnd<T> {
    shared: Arc<Shared<T>>,
    read: u8,
}

/// The two ends over `slots`; the reader starts on `slots[1]`.
pub fn triple<T: Send>(slots: [T; 3]) -> (WriteEnd<T>, ReadEnd<T>) {
    let shared = Arc::new(Shared {
        slots: slots.map(UnsafeCell::new),
        back: AtomicU8::new(2),
    });
    (
        WriteEnd {
            shared: shared.clone(),
            write: 0,
        },
        ReadEnd { shared, read: 1 },
    )
}

impl<T: Send> WriteEnd<T> {
    /// The writer's own slot, to fill before [`publish`](Self::publish).
    /// It holds whatever an earlier publish left there.
    pub fn slot(&mut self) -> &mut T {
        // SAFETY: the writer owns slot `write` until `publish` swaps it
        // away, which takes `&mut self`, so this borrow ends first.
        unsafe { &mut *self.shared.slots[self.write as usize].get() }
    }

    /// Make the writer's slot the newest value.
    pub fn publish(&mut self) {
        let old = self.shared.back.swap(self.write | FRESH, Ordering::AcqRel);
        self.write = old & INDEX;
    }
}

impl<T: Send> ReadEnd<T> {
    /// Take the newest value if one was published since the last call.
    /// True if the reader's value changed. Wait-free.
    #[inline]
    pub fn refresh(&mut self) -> bool {
        if self.shared.back.load(Ordering::Relaxed) & FRESH == 0 {
            return false;
        }
        let old = self.shared.back.swap(self.read, Ordering::AcqRel);
        self.read = old & INDEX;
        true
    }

    /// The reader's current value.
    #[inline]
    pub fn get(&self) -> &T {
        // SAFETY: the reader owns slot `read`; it changes only in
        // `refresh`, which takes `&mut self`, so this borrow ends first.
        unsafe { &*self.shared.slots[self.read as usize].get() }
    }

    /// The reader's current value, to change in place (what it holds goes
    /// back to the writer with the slot, to drop there).
    #[inline]
    pub fn get_mut(&mut self) -> &mut T {
        // SAFETY: the reader owns slot `read`; it changes only in
        // `refresh`, which takes `&mut self`, so this borrow ends first.
        unsafe { &mut *self.shared.slots[self.read as usize].get() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reader_takes_the_newest_value_and_skips_the_ones_it_missed() {
        let (mut w, mut r) = triple([0u32; 3]);
        assert!(!r.refresh());
        for v in 1..=5 {
            *w.slot() = v;
            w.publish();
        }
        assert!(r.refresh());
        assert_eq!(*r.get(), 5);
        assert!(!r.refresh());
        assert_eq!(*r.get(), 5);
    }

    /// A value is dropped by the writer, when it fills the slot again.
    #[test]
    fn a_replaced_value_goes_back_to_the_writer() {
        let held = Arc::new(());
        let (mut w, mut r) = triple([None, None, None]);
        *w.slot() = Some(held.clone());
        w.publish();
        r.refresh();
        *w.slot() = None;
        w.publish();
        r.refresh();
        assert_eq!(Arc::strong_count(&held), 2, "the reader frees nothing");
        *w.slot() = None;
        w.publish();
        *w.slot() = None;
        assert_eq!(Arc::strong_count(&held), 1);
    }
}
