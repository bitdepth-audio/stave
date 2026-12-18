//! A global allocator that counts, for the tests that hold a piece of
//! code to a number of allocations (zero, on the audio thread). A test
//! binary installs it and reads a closure's count:
//!
//! ```
//! use stave_alloc_count::{allocations_in, Counting, Threads};
//!
//! #[global_allocator]
//! static ALLOCATOR: Counting = Counting;
//!
//! let (n, sum) = allocations_in(Threads::Calling, || [1, 2, 3].iter().sum::<i32>());
//! assert_eq!((n, sum), (0, 6));
//! let (n, _) = allocations_in(Threads::Calling, || std::hint::black_box(vec![0u8; 3]));
//! assert_eq!(n, 1);
//! ```
//!
//! Outside [`allocations_in`] it is the system allocator with one
//! relaxed load and one thread-local read on each allocation. It has no
//! dependencies, so any crate's tests can use it. Where a test must
//! stop at the first allocation instead (an abort that names it),
//! `assert_no_alloc` is the tool.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The system allocator, counting every allocation and reallocation
/// (not frees) made while [`allocations_in`] runs.
pub struct Counting;

/// Whose allocations [`allocations_in`] counts.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Threads {
    /// The calling thread's alone: tests of one binary running side by
    /// side do not see each other's.
    Calling,
    /// Every thread's of the process (worker threads included). The
    /// test binary must hold nothing else that runs meanwhile.
    All,
}

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}
static ALL_ARMED: AtomicBool = AtomicBool::new(false);
static ALL_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALL_BYTES: AtomicUsize = AtomicUsize::new(0);

fn count(bytes: usize) {
    if ALL_ARMED.load(Ordering::Relaxed) {
        ALL_COUNT.fetch_add(1, Ordering::Relaxed);
        ALL_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
    // `try_with`: a thread being torn down may free and allocate after
    // its thread-locals are gone.
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            COUNT.with(|c| c.set(c.get() + 1));
            BYTES.with(|b| b.set(b.get().saturating_add(bytes)));
        }
    });
}

// SAFETY: every method forwards to `System` with the caller's arguments,
// unchanged; counting touches only atomics and thread-local cells, and
// never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller's contract for `alloc`, passed through.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller's contract for `alloc_zeroed`, passed through.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` through the methods here.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        // SAFETY: the caller's contract for `realloc`, passed through.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Stops the counting when `allocations_in` returns or unwinds.
struct Disarm(Threads);

impl Drop for Disarm {
    fn drop(&mut self) {
        match self.0 {
            Threads::Calling => ARMED.with(|a| a.set(false)),
            Threads::All => ALL_ARMED.store(false, Ordering::SeqCst),
        }
    }
}

/// How many times `f` allocated or reallocated on `threads`, and what
/// it returned. Reads zero unless [`Counting`] is the binary's global
/// allocator. A panic in `f` stops the counting as it passes.
pub fn allocations_in<T>(threads: Threads, f: impl FnOnce() -> T) -> (usize, T) {
    let (n, _, out) = bytes_in(threads, f);
    (n, out)
}

/// How many times and how many total bytes `f` allocated or reallocated
/// on `threads`, and what it returned. Reads zero unless [`Counting`]
/// is the binary's global allocator.
pub fn bytes_in<T>(threads: Threads, f: impl FnOnce() -> T) -> (usize, usize, T) {
    match threads {
        Threads::Calling => {
            COUNT.with(|c| c.set(0));
            BYTES.with(|b| b.set(0));
            ARMED.with(|a| a.set(true));
        }
        Threads::All => {
            ALL_COUNT.store(0, Ordering::SeqCst);
            ALL_BYTES.store(0, Ordering::SeqCst);
            ALL_ARMED.store(true, Ordering::SeqCst);
        }
    }
    let disarm = Disarm(threads);
    let out = f();
    drop(disarm);
    let (n, bytes) = match threads {
        Threads::Calling => (COUNT.with(Cell::get), BYTES.with(Cell::get)),
        Threads::All => (
            ALL_COUNT.load(Ordering::SeqCst),
            ALL_BYTES.load(Ordering::SeqCst),
        ),
    };
    (n, bytes, out)
}
