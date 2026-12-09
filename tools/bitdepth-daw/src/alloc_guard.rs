//! Test builds only: a global allocator that counts the allocations a
//! thread makes while armed, so a test can prove an audio-thread path
//! allocates nothing (as the engine's no-allocation tests do, without
//! failing the other tests that share the binary).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn note() {
    // `try_with`: the thread-locals may be gone while a thread exits.
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        }
    });
}

// SAFETY: every call goes straight to the system allocator; counting
// touches only const-initialised thread-locals, which never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: the caller's contract, passed on.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Run `f` armed; the allocations it made on this thread.
pub fn count<R>(f: impl FnOnce() -> R) -> usize {
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    let _ = f();
    ARMED.with(|a| a.set(false));
    COUNT.with(|c| c.get())
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_counts_this_threads_allocations_while_armed() {
        assert_eq!(super::count(|| Vec::<u8>::with_capacity(16)), 1);
        assert_eq!(super::count(|| 1 + 1), 0);
    }
}
