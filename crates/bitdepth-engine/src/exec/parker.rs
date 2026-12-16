//! How an idle worker waits for the next piece of work: it parks on the
//! pool's work sequence.
//!
//! Work appears when a block starts or a finishing cluster readies more
//! successors than it keeps for itself. Waking a parked worker costs a
//! syscall on the thread that published the work (possibly the device
//! callback), the one deliberate syscall on the audio path.
//!
//! [`Parker`] is all the pool sees. What a worker sleeps in is chosen in
//! this file and nowhere else: Darwin's `__ulock` on macOS, where one
//! syscall wakes every sleeper, and `std::thread::park` everywhere else.

#[cfg(target_os = "macos")]
use ulock::Ulock as Native;
#[cfg(not(target_os = "macos"))]
use unpark::Unpark as Native;

/// A work sequence and the threads asleep on it.
///
/// No wake-up is lost: a waiter announces itself and then reads the
/// sequence; a waker moves the sequence and then looks for announced
/// waiters, every one of those four operations `SeqCst`. So either the
/// waiter sees the new sequence and does not sleep, or the waker sees the
/// waiter and wakes it.
pub(crate) trait Sleep {
    /// For at most `workers` waiting threads.
    fn new(workers: usize) -> Self;
    /// The sequence now.
    fn seq(&self) -> u32;
    /// Sleep while the sequence still reads `seen`.
    fn wait(&self, seen: u32);
    /// Move the sequence and wake up to `n` sleepers (more is allowed).
    /// Never allocates.
    fn wake(&self, n: usize);
    /// Move the sequence and wake every sleeper.
    fn wake_all(&self);
}

/// The pool's work sequence and the workers asleep on it.
///
/// A worker reads [`seq`](Self::seq), looks for work, and if there is none
/// [`wait`](Self::wait)s for the sequence to move past what it read. Whoever
/// publishes work moves it and wakes sleepers in one call, [`wake`](Self::wake)
/// or [`wake_all`](Self::wake_all).
pub(crate) struct Parker<S = Native>(S);

impl<S: Sleep> Parker<S> {
    /// A parker for `workers` waiting threads.
    pub(crate) fn new(workers: usize) -> Self {
        Self(S::new(workers))
    }

    /// The sequence now: what to hand [`wait`](Self::wait) after finding
    /// no work.
    #[inline]
    pub(crate) fn seq(&self) -> u32 {
        self.0.seq()
    }

    /// Block the calling worker until the sequence has moved past `seen`.
    #[inline]
    pub(crate) fn wait(&self, seen: u32) {
        self.0.wait(seen);
    }

    /// Announce `n` new pieces of work: move the sequence and wake up to
    /// `n` sleeping workers. Never allocates.
    #[inline]
    pub(crate) fn wake(&self, n: usize) {
        self.0.wake(n);
    }

    /// Move the sequence and wake every worker.
    pub(crate) fn wake_all(&self) {
        self.0.wake_all();
    }
}

/// Darwin's 32-bit compare-and-wait on the sequence word itself: the
/// kernel keeps the queue, and one call wakes all of it.
#[cfg(target_os = "macos")]
mod ulock {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    use crossbeam_utils::CachePadded;

    /// Darwin `UL_COMPARE_AND_WAIT` (32-bit futex compare-and-wait).
    const UL_COMPARE_AND_WAIT: u32 = 1;
    /// Wake all waiters on the address in one kernel call.
    const ULF_WAKE_ALL: u32 = 0x0000_0100;
    /// Return negative errno directly instead of touching thread-local `errno`.
    const ULF_NO_ERRNO: u32 = 0x0100_0000;

    extern "C" {
        fn __ulock_wait(operation: u32, addr: *const c_void, value: u64, timeout_us: u32) -> i32;
        fn __ulock_wake(operation: u32, addr: *const c_void, wake_value: u64) -> i32;
    }

    /// Wake sleepers on `word`: all of them with `ULF_WAKE_ALL` in
    /// `flags`, one without.
    #[inline]
    fn wake(word: &AtomicU32, flags: u32) {
        // SAFETY: `word` is a valid, aligned 32-bit atomic; `__ulock_wake`
        // wakes threads sleeping in `__ulock_wait` on its address.
        unsafe {
            __ulock_wake(
                UL_COMPARE_AND_WAIT | ULF_NO_ERRNO | flags,
                std::ptr::from_ref(word).cast::<c_void>(),
                0,
            );
        }
    }

    pub(crate) struct Ulock {
        /// The sequence: the word the kernel compares and sleeps on.
        seq: CachePadded<AtomicU32>,
        /// Workers asleep (or about to sleep) on the sequence.
        sleepers: CachePadded<AtomicUsize>,
    }

    impl super::Sleep for Ulock {
        /// The kernel keeps the queue, whatever its length.
        fn new(_workers: usize) -> Self {
            Self {
                seq: CachePadded::new(AtomicU32::new(0)),
                sleepers: CachePadded::new(AtomicUsize::new(0)),
            }
        }

        #[inline]
        fn seq(&self) -> u32 {
            self.seq.load(Ordering::Acquire)
        }

        #[inline]
        fn wait(&self, seen: u32) {
            let moved = || self.seq.load(Ordering::SeqCst) != seen;
            // A brief spin catches back-to-back successor hand-offs within
            // the same block without a kernel trip.
            for _ in 0..32 {
                if moved() {
                    return;
                }
                std::hint::spin_loop();
            }
            self.sleepers.fetch_add(1, Ordering::SeqCst);
            while !moved() {
                // SAFETY: `seq` is a valid, aligned 32-bit atomic;
                // `__ulock_wait` compares it with `seen` atomically and
                // sleeps until woken if they are equal.
                unsafe {
                    __ulock_wait(
                        UL_COMPARE_AND_WAIT | ULF_NO_ERRNO,
                        std::ptr::from_ref::<AtomicU32>(&self.seq).cast::<c_void>(),
                        u64::from(seen),
                        0,
                    );
                }
            }
            self.sleepers.fetch_sub(1, Ordering::Relaxed);
        }

        #[inline]
        fn wake(&self, n: usize) {
            self.seq.fetch_add(1, Ordering::SeqCst);
            if self.sleepers.load(Ordering::SeqCst) > 0 {
                wake(&self.seq, if n == 1 { 0 } else { ULF_WAKE_ALL });
            }
        }

        fn wake_all(&self) {
            self.seq.fetch_add(1, Ordering::SeqCst);
            wake(&self.seq, ULF_WAKE_ALL);
        }
    }
}

/// `std::thread::park`: each waiting thread takes one of the slots for
/// good the first time it waits, and a waker unparks sleeping slots.
#[cfg(any(not(target_os = "macos"), test))]
mod unpark {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::OnceLock;
    use std::thread::{self, Thread};

    use crossbeam_utils::CachePadded;

    #[derive(Default)]
    struct Slot {
        /// The slot's thread is parked, or about to park.
        sleeping: AtomicBool,
        /// Set before `sleeping` is first raised, and never changed.
        thread: OnceLock<Thread>,
    }

    pub(crate) struct Unpark {
        seq: CachePadded<AtomicU32>,
        slots: Box<[CachePadded<Slot>]>,
    }

    impl Unpark {
        /// The calling thread's slot, claimed on its first wait.
        fn slot(&self) -> &Slot {
            let me = thread::current();
            self.slots
                .iter()
                .map(|slot| &**slot)
                .find(|slot| slot.thread.get_or_init(|| me.clone()).id() == me.id())
                .expect("more threads wait on a pool than it has workers")
        }
    }

    impl super::Sleep for Unpark {
        fn new(workers: usize) -> Self {
            Self {
                seq: CachePadded::new(AtomicU32::new(0)),
                slots: (0..workers).map(|_| CachePadded::default()).collect(),
            }
        }

        fn seq(&self) -> u32 {
            self.seq.load(Ordering::Acquire)
        }

        /// Announces before every park, not once: a waker still walking
        /// the slots for the move this waiter already read (`seen`) may
        /// lower its flag and unpark it, and it then parks again for the
        /// next move, which must find the flag up.
        fn wait(&self, seen: u32) {
            let slot = self.slot();
            loop {
                slot.sleeping.store(true, Ordering::SeqCst);
                if self.seq.load(Ordering::SeqCst) != seen {
                    break;
                }
                thread::park();
            }
            slot.sleeping.store(false, Ordering::SeqCst);
        }

        fn wake(&self, n: usize) {
            self.seq.fetch_add(1, Ordering::SeqCst);
            let mut left = n;
            for slot in self.slots.iter() {
                if left == 0 {
                    break;
                }
                if slot.sleeping.load(Ordering::SeqCst)
                    && slot.sleeping.swap(false, Ordering::SeqCst)
                {
                    if let Some(thread) = slot.thread.get() {
                        thread.unpark();
                    }
                    left -= 1;
                }
            }
        }

        fn wake_all(&self) {
            self.wake(usize::MAX);
        }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;

        use super::Unpark;
        use crate::exec::parker::tests::until;
        use crate::exec::parker::Sleep;

        /// A waiter that read the sequence after its last move can be
        /// unparked by the waker of that move. It sleeps on, and the next
        /// wake has to find it.
        #[test]
        fn a_waiter_unparked_for_a_move_it_already_saw_hears_the_next_one() {
            let sleep = Arc::new(Unpark::new(1));
            // The waiter read the sequence after its first move.
            sleep.seq.store(1, Ordering::SeqCst);
            let waiter = {
                let sleep = sleep.clone();
                std::thread::spawn(move || sleep.wait(1))
            };
            let asleep = || sleep.slots[0].sleeping.load(Ordering::SeqCst);
            until("the waiter never announced itself", asleep);
            // The first move's waker, still walking the slots: it lowers
            // the flag and unparks, with the sequence where the waiter
            // saw it.
            assert!(sleep.slots[0].sleeping.swap(false, Ordering::SeqCst));
            sleep.slots[0].thread.get().expect("claimed").unpark();
            until("the waiter parked again unannounced", asleep);
            sleep.wake(1);
            waiter.join().unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{Parker, Sleep};

    const WORKERS: usize = 3;

    /// Wait (yielding) until `done`, or panic with `what` after 20 s.
    pub(super) fn until(what: &str, done: impl Fn() -> bool) {
        let give_up = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < give_up, "{what}");
            std::thread::yield_now();
        }
    }

    /// `WORKERS` threads each wait for the sequence to move `rounds`
    /// times, counting every return in `woken`. The waker moves it with
    /// `wake` and then requires every waiter to come back, without waking
    /// again: one lost wake-up and the round never ends.
    fn every_wake_reaches_every_waiter<S: Sleep + Send + Sync + 'static>(
        rounds: usize,
        wake: impl Fn(&Parker<S>),
    ) {
        let parker = Arc::new(Parker::<S>::new(WORKERS));
        let woken = Arc::new(AtomicUsize::new(0));
        let waiters: Vec<_> = (0..WORKERS)
            .map(|_| {
                let (parker, woken) = (parker.clone(), woken.clone());
                std::thread::spawn(move || {
                    let mut seen = 0;
                    for _ in 0..rounds {
                        parker.wait(seen);
                        let now = parker.seq();
                        assert_ne!(now, seen, "woke with the sequence unmoved");
                        seen = now;
                        woken.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        for round in 1..=rounds {
            wake(&parker);
            until("a waiter slept through a wake", || {
                woken.load(Ordering::SeqCst) == round * WORKERS
            });
        }
        for w in waiters {
            w.join().unwrap();
        }
    }

    /// A waiter's `seen` trails the sequence by at most one here: each
    /// round moves it once and waits for every waiter.
    const ROUNDS: usize = 5_000;

    #[test]
    fn wake_all_reaches_every_waiter() {
        every_wake_reaches_every_waiter::<super::Native>(ROUNDS, Parker::wake_all);
    }

    #[test]
    fn a_wake_for_every_worker_reaches_every_waiter() {
        every_wake_reaches_every_waiter::<super::Native>(ROUNDS, |p| p.wake(WORKERS));
    }

    #[test]
    fn unpark_wake_all_reaches_every_waiter() {
        every_wake_reaches_every_waiter::<super::unpark::Unpark>(ROUNDS, Parker::wake_all);
    }

    #[test]
    fn unpark_a_wake_for_every_worker_reaches_every_waiter() {
        every_wake_reaches_every_waiter::<super::unpark::Unpark>(ROUNDS, |p| p.wake(WORKERS));
    }
}
