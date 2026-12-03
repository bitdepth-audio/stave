//! The lock-free triple buffer that carries point lists from the writer to
//! the one reader.
//!
//! Three preallocated slots. At any moment the writer owns one, the reader
//! owns one and the third is the "back" slot, whose index lives in one
//! atomic byte together with a `FRESH` bit. Publishing fills the writer's
//! slot, then swaps it into the back position with `FRESH` set and takes
//! the old back slot as its next one. The reader, when `FRESH` is set,
//! swaps its slot into the back position and takes the newest list.
//!
//! Each side touches only the slot it owns, and ownership only moves by
//! one atomic swap, so neither side ever waits for the other (both are
//! wait-free), the reader never sees a list being written, and nothing is
//! allocated after construction.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;

use super::Point;

/// Low bits of `back`: the index of the back slot.
const INDEX: u8 = 0b011;
/// High bit of `back`: the back slot holds a list the reader has not taken.
const FRESH: u8 = 0b100;

/// One preallocated point list.
struct Slot {
    points: Box<[Point]>,
    len: usize,
}

/// State shared by the two ends.
struct Shared {
    slots: [UnsafeCell<Slot>; 3],
    back: AtomicU8,
    active: AtomicBool,
}

// SAFETY: each slot is accessed only by the end that owns it (the
// writer's `write` index, the reader's `read` index), and ownership moves
// only through `back.swap(.., AcqRel)`, which orders every access to a
// slot before the swap that hands it over against every access after the
// swap that takes it.
unsafe impl Sync for Shared {}

/// The writer end: fills its own slot and swaps it into the back position.
pub(crate) struct WriteEnd {
    shared: Arc<Shared>,
    write: u8,
    capacity: usize,
}

/// The reader end: takes the back slot when it is fresh and reads its own.
pub(crate) struct ReadEnd {
    shared: Arc<Shared>,
    read: u8,
}

/// Three empty slots of `capacity` points each, the lane active.
pub(crate) fn triple(capacity: usize) -> (WriteEnd, ReadEnd) {
    let slot = || {
        UnsafeCell::new(Slot {
            points: vec![Point::linear(0.0, 0.0); capacity].into_boxed_slice(),
            len: 0,
        })
    };
    let shared = Arc::new(Shared {
        slots: [slot(), slot(), slot()],
        back: AtomicU8::new(2),
        active: AtomicBool::new(true),
    });
    (
        WriteEnd {
            shared: shared.clone(),
            write: 0,
            capacity,
        },
        ReadEnd { shared, read: 1 },
    )
}

impl WriteEnd {
    /// Points each slot holds.
    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    /// Copy `points` (at most `capacity()`) into the writer's slot and make
    /// it the newest list.
    pub(crate) fn publish(&mut self, points: &[Point]) {
        // SAFETY: the writer owns slot `write` until the swap below.
        let slot = unsafe { &mut *self.shared.slots[self.write as usize].get() };
        slot.points[..points.len()].copy_from_slice(points);
        slot.len = points.len();
        let old = self.shared.back.swap(self.write | FRESH, Ordering::AcqRel);
        self.write = old & INDEX;
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.shared.active.store(active, Ordering::Relaxed);
    }
}

impl ReadEnd {
    /// Take the newest list if one was published since the last call.
    /// True if the reader's list changed. Wait-free.
    #[inline]
    pub(crate) fn refresh(&mut self) -> bool {
        if self.shared.back.load(Ordering::Relaxed) & FRESH == 0 {
            return false;
        }
        let old = self.shared.back.swap(self.read, Ordering::AcqRel);
        self.read = old & INDEX;
        true
    }

    /// The reader's current list.
    #[inline]
    pub(crate) fn points(&self) -> &[Point] {
        // SAFETY: the reader owns slot `read`; it changes only in
        // `refresh`, which takes `&mut self`, so this borrow ends first.
        let slot = unsafe { &*self.shared.slots[self.read as usize].get() };
        &slot.points[..slot.len]
    }

    #[inline]
    pub(crate) fn active(&self) -> bool {
        self.shared.active.load(Ordering::Relaxed)
    }
}
