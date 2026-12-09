//! The integration tests as one test binary: every file beside this one
//! is a module of it, so the crate and its dependencies are linked once
//! and not once per file. Run one file's tests with its module as the
//! filter: `cargo test -p stave-dsp --test it stft::`.
//!
//! `datasheet.rs` stays a binary of its own (Cargo.toml): the scripts
//! that time every stage run it by name.
//!
//! The binary's allocator counts, for the no-allocation tests
//! (`learned_no_alloc.rs`, `realtime_effects.rs`). It is armed per
//! thread, so it counts only inside the calling test's
//! [`allocations_in`] and every other test runs on the system allocator
//! unchanged.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            COUNT.with(|c| c.set(c.get() + 1));
        }
    });
}

// SAFETY: every method forwards to `System` with the caller's arguments,
// unchanged; counting touches only thread-local cells.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract for `alloc`, passed through.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract for `alloc_zeroed`, passed through.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` via the methods above.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's contract for `realloc`, passed through.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How many times `f` allocated or reallocated on this thread.
fn allocations_in(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    f();
    ARMED.with(|a| a.set(false));
    COUNT.with(Cell::get)
}

mod aliasing_budgets;
mod block_api;
mod convolver_crossfade;
mod convolver_properties;
mod fft_properties;
mod fir_design;
mod impulse_response;
mod kernel_properties;
mod learned_no_alloc;
mod learned_rates;
mod minblep_tables;
mod nam_parity;
mod nan_recovery;
mod realtime_effects;
mod sample_rate_range;
mod stft;
mod tail_properties;
mod voice_properties;
