//! `RtCell`: interior mutability for schedule data guarded by executor rules.

use std::cell::UnsafeCell;

/// A cell whose contents one thread at a time may mutate, as the executor
/// arranges (the worker running a cluster, or worker 0 between blocks).
/// Access goes through a raw pointer; every use states why it is exclusive.
pub(crate) struct RtCell<T>(UnsafeCell<T>);

// SAFETY: the executor hands each cell to one thread at a time with
// Acquire/Release ordering (ready-queue push/pop, dependency counters,
// block boundaries), so moving `T: Send` between threads is sound.
unsafe impl<T: Send> Sync for RtCell<T> {}

impl<T> RtCell<T> {
    pub(crate) fn new(v: T) -> Self {
        Self(UnsafeCell::new(v))
    }

    /// Raw pointer to the contents.
    #[inline]
    pub(crate) fn ptr(&self) -> *mut T {
        self.0.get()
    }
}
