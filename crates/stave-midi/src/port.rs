//! Where a backend's callbacks deliver: one value they take turns at.
//!
//! The systems call back on threads of their own (CoreMIDI's receive
//! thread, one WinMM driver thread per device, the ALSA read thread),
//! and what they deliver to has a single producer. A [`Port`] hands it
//! to one call at a time and never blocks: a call that cannot get in
//! spins, as long as its caller allows, then counts a loss.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::source::Source;

/// What an input's port delivers to: `(source, time, message)`, as
/// [`crate::Input::open`] documents.
pub(crate) type Deliver = Box<dyn FnMut(u32, u64, [u8; 3]) + Send>;

/// Which sources an input connects.
pub(crate) type Wanted = Box<dyn Fn(&Source) -> bool + Send>;

/// A `T` shared by callbacks that must not overlap.
pub(crate) struct Port<T> {
    to: UnsafeCell<T>,
    /// Held while a call uses `to`.
    busy: AtomicBool,
    /// Calls that gave up, each having delivered nothing; and what a
    /// backend counts with [`Port::lose`].
    lost: Arc<AtomicU64>,
    /// Told after a call that delivered, once `to` is free again.
    delivered: Box<dyn Fn() + Send + Sync>,
}

// SAFETY: `to` is only reached through `with`, which gives it to the one
// call that holds `busy`: threads take turns at the `T`, never share it,
// which `T: Send` allows. The other fields are `Sync` themselves.
unsafe impl<T: Send> Sync for Port<T> {}

impl<T> Port<T> {
    /// A port to `to`, counting its losses in `lost` and calling
    /// `delivered` after each call that delivered something.
    pub(crate) fn new(
        to: T,
        lost: Arc<AtomicU64>,
        delivered: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            to: UnsafeCell::new(to),
            busy: AtomicBool::new(false),
            lost,
            delivered: Box::new(delivered),
        }
    }

    /// Runs `f` on the value unless another call is using it. `f`
    /// returns whether it delivered anything; if so `delivered` is
    /// called, after the value is released, so that whatever it does (a
    /// wake is a system call) holds no other callback up.
    ///
    /// While another call has the value this one tries `spins` more
    /// times, then gives up: `f` does not run and one loss is counted.
    /// With 0 it never waits, which suits a system that calls back from
    /// one thread, where a second call can only be a re-entry.
    pub(crate) fn with(&self, spins: u32, f: impl FnOnce(&mut T) -> bool) {
        let mut left = spins;
        while self.busy.swap(true, Ordering::Acquire) {
            if left == 0 {
                self.lose();
                return;
            }
            left -= 1;
            std::hint::spin_loop();
        }
        // SAFETY: `busy` is held, so no other call has the value.
        let delivered = f(unsafe { &mut *self.to.get() });
        self.busy.store(false, Ordering::Release);
        if delivered {
            (self.delivered)();
        }
    }

    /// Counts one loss that happened before the port (the system
    /// dropped input).
    pub(crate) fn lose(&self) {
        self.lost.fetch_add(1, Ordering::Relaxed);
    }
}

/// A port the backends' tests deliver to, and what reached it.
#[cfg(test)]
pub(crate) mod collect {
    use super::*;
    use std::sync::mpsc;

    /// One delivery: `(source, time, message)`.
    pub(crate) type Delivered = (u32, u64, [u8; 3]);

    /// The receiving side of [`port`].
    pub(crate) struct Collected {
        delivered: mpsc::Receiver<Delivered>,
        lost: Arc<AtomicU64>,
    }

    impl Collected {
        /// Everything delivered since the last call, in order.
        pub(crate) fn take(&self) -> Vec<Delivered> {
            self.delivered.try_iter().collect()
        }

        pub(crate) fn lost(&self) -> u64 {
            self.lost.load(Ordering::Relaxed)
        }
    }

    /// A port whose deliveries are collected.
    pub(crate) fn port() -> (Port<Deliver>, Collected) {
        let (deliver, delivered) = mpsc::channel();
        let lost = Arc::new(AtomicU64::new(0));
        let deliver: Deliver = Box::new(move |source, time, message| {
            let _ = deliver.send((source, time, message));
        });
        let collected = Collected {
            delivered,
            lost: lost.clone(),
        };
        (Port::new(deliver, lost, || {}), collected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::{mpsc, OnceLock};
    use std::time::Duration;

    /// A port to a list, with its loss and delivered counts.
    fn port() -> (Arc<Port<Vec<u8>>>, Arc<AtomicU64>, Arc<AtomicU32>) {
        let (lost, signals) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU32::new(0)));
        let signal = signals.clone();
        let port = Port::new(Vec::new(), lost.clone(), move || {
            signal.fetch_add(1, Ordering::Relaxed);
        });
        (Arc::new(port), lost, signals)
    }

    /// What the port holds.
    fn held(port: &Port<Vec<u8>>) -> Vec<u8> {
        let mut held = Vec::new();
        port.with(0, |list| {
            held = list.clone();
            false
        });
        held
    }

    #[test]
    fn a_call_reaches_the_value_and_signals_only_what_it_delivered() {
        let (port, lost, signals) = port();
        port.with(0, |list| {
            list.push(1);
            true
        });
        assert_eq!(signals.load(Ordering::Relaxed), 1);
        port.with(0, |list| {
            list.push(2);
            false
        });
        assert_eq!(signals.load(Ordering::Relaxed), 1);
        assert_eq!(held(&port), [1, 2]);
        assert_eq!(lost.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_call_that_cannot_get_in_runs_nothing_and_counts_one_loss() {
        let (port, lost, signals) = port();
        // A callback re-entered while it holds the value.
        port.with(0, |_| {
            for spins in [0, 1000] {
                port.with(spins, |list| {
                    list.push(9);
                    true
                });
            }
            false
        });
        assert_eq!(lost.load(Ordering::Relaxed), 2);
        assert_eq!(held(&port), []);
        assert_eq!(signals.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_value_is_free_again_when_delivery_is_signalled() {
        let lost = Arc::new(AtomicU64::new(0));
        let slot: Arc<OnceLock<Arc<Port<Vec<u8>>>>> = Arc::default();
        let signalled = slot.clone();
        // The signal's receiver uses the port at once, without waiting.
        let port = Arc::new(Port::new(Vec::new(), lost.clone(), move || {
            signalled.get().unwrap().with(0, |list: &mut Vec<u8>| {
                list.push(2);
                false
            });
        }));
        assert!(slot.set(port.clone()).is_ok());
        port.with(0, |list| {
            list.push(1);
            true
        });
        assert_eq!(held(&port), [1, 2]);
        assert_eq!(lost.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_call_spins_until_another_thread_is_done() {
        let (port, lost, signals) = port();
        let (inside, entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let holder = std::thread::spawn({
            let port = port.clone();
            move || {
                port.with(0, |list| {
                    inside.send(()).unwrap();
                    released.recv().unwrap();
                    list.push(1);
                    true
                })
            }
        });
        entered.recv().unwrap();
        let (starting, started) = mpsc::channel();
        let waiter = std::thread::spawn({
            let port = port.clone();
            move || {
                starting.send(()).unwrap();
                port.with(u32::MAX, |list| {
                    list.push(2);
                    true
                })
            }
        });
        // Let the second call find the value taken before it is freed.
        started.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        release.send(()).unwrap();
        holder.join().unwrap();
        waiter.join().unwrap();
        assert_eq!(held(&port), [1, 2]);
        assert_eq!(lost.load(Ordering::Relaxed), 0);
        assert_eq!(signals.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn an_inputs_port_delivers_to_its_callback_in_order() {
        let (port, collected) = collect::port();
        port.with(0, |deliver| {
            deliver(7, 100, [0x90, 60, 100]);
            deliver(7, 101, [0x80, 60, 0]);
            true
        });
        port.lose();
        assert_eq!(
            collected.take(),
            [(7, 100, [0x90, 60, 100]), (7, 101, [0x80, 60, 0])]
        );
        assert_eq!(collected.take(), []);
        assert_eq!(collected.lost(), 1);
    }

    #[test]
    fn a_backend_counts_what_the_system_lost() {
        let (port, lost, _) = port();
        port.lose();
        port.lose();
        assert_eq!(lost.load(Ordering::Relaxed), 2);
    }
}
