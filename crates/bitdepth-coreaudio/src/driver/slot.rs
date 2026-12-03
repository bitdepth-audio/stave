//! The cell a [`Driver`](super::Driver) hands its engine to the stream's
//! IO callback through, and takes it back from.

use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

/// Holds at most one engine for the IO callback.
///
/// The callback raises `busy` and then loads the pointer; `take` swaps
/// the pointer out and then waits for `busy` to fall (a Dekker handshake
/// under SeqCst). So once `take` returns, no callback holds the engine
/// and later callbacks find the slot empty, whether or not the device
/// ever stops calling.
pub(crate) struct EngineSlot<E> {
    engine: AtomicPtr<E>,
    busy: AtomicBool,
}

// SAFETY: the slot owns a `Box<E>` and hands `&mut E` to one thread at a
// time (the callback, between `busy` raised and lowered), so it may be
// shared and sent whenever `E` may be sent.
unsafe impl<E: Send> Send for EngineSlot<E> {}
// SAFETY: as above.
unsafe impl<E: Send> Sync for EngineSlot<E> {}

/// Lowers `busy` when the callback is done, even if it panicked.
struct Busy<'a>(&'a AtomicBool);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl<E> EngineSlot<E> {
    pub(crate) fn new() -> Self {
        Self {
            engine: AtomicPtr::new(std::ptr::null_mut()),
            busy: AtomicBool::new(false),
        }
    }

    /// Hand `engine` to the callback. The slot must be empty.
    pub(crate) fn put(&self, engine: Box<E>) {
        let old = self.engine.swap(Box::into_raw(engine), Ordering::SeqCst);
        debug_assert!(old.is_null(), "engine slot already full");
    }

    /// Take the engine back, waiting for a callback that is using it.
    pub(crate) fn take(&self) -> Option<Box<E>> {
        let p = self.engine.swap(std::ptr::null_mut(), Ordering::SeqCst);
        while self.busy.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        // SAFETY: `p` came from `Box::into_raw` in `put`, and no callback
        // holds it any more (see the type's docs).
        (!p.is_null()).then(|| unsafe { Box::from_raw(p) })
    }

    /// On the IO thread: run `f` on the engine if the slot holds one.
    /// Never blocks or allocates.
    pub(crate) fn with(&self, f: impl FnOnce(&mut E)) {
        self.busy.store(true, Ordering::SeqCst);
        let _busy = Busy(&self.busy);
        let p = self.engine.load(Ordering::SeqCst);
        if !p.is_null() {
            // SAFETY: `take` cannot free it until `busy` falls, and only
            // one callback runs at a time.
            f(unsafe { &mut *p });
        }
    }
}

impl<E> Drop for EngineSlot<E> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

#[cfg(test)]
mod tests {
    use super::EngineSlot;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;

    #[test]
    fn take_waits_for_the_callback_and_returns_the_engine() {
        let slot = Arc::new(EngineSlot::new());
        let stop = Arc::new(AtomicBool::new(false));
        let rendered = Arc::new(AtomicU64::new(0));
        let (s, st, r) = (slot.clone(), stop.clone(), rendered.clone());
        let callback = std::thread::spawn(move || {
            while !st.load(Ordering::Relaxed) {
                s.with(|e: &mut u64| {
                    *e += 1;
                    r.fetch_add(1, Ordering::Relaxed);
                });
            }
        });
        // Let the callback render once before racing it: on a loaded CI
        // runner it may otherwise never be scheduled during the rounds.
        slot.put(Box::new(0u64));
        while rendered.load(Ordering::Relaxed) == 0 {
            std::thread::yield_now();
        }
        assert!(*slot.take().expect("engine comes back") > 0);
        for round in 0..200 {
            slot.put(Box::new(0u64));
            std::thread::yield_now();
            let engine = slot.take().expect("engine comes back");
            let seen = *engine;
            // Nobody touches it once taken.
            std::thread::yield_now();
            assert_eq!(*engine, seen, "round {round}");
        }
        stop.store(true, Ordering::Relaxed);
        callback.join().unwrap();
        assert!(slot.take().is_none());
    }

    #[test]
    fn a_panicking_callback_does_not_wedge_take() {
        let slot = EngineSlot::new();
        slot.put(Box::new(1u8));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            slot.with(|_: &mut u8| panic!("callback panicked"));
        }));
        assert!(r.is_err());
        assert_eq!(slot.take().as_deref(), Some(&1));
    }
}
