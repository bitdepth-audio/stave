//! The buffer arena: every channel buffer a schedule uses, in one block.

use std::alloc::{alloc_zeroed, dealloc, handle_alloc_error, Layout};
use std::cell::UnsafeCell;

use crossbeam_utils::CachePadded;

/// Apple Silicon L1/L2 cache line size (128 bytes = 32 f32 samples).
const CACHE_LINE_BYTES: usize = 128;
const CACHE_LINE_FLOATS: usize = CACHE_LINE_BYTES / std::mem::size_of::<f32>();

/// Per-buffer runtime metadata, padded to its own cache line so parallel
/// workers updating distinct buffers never false-share.
struct BufMeta {
    silent: bool,
    zeroed: u32,
}

/// `buffers` channel buffers of `stride` floats each (128-byte aligned),
/// plus cache-line-isolated silence/zeroed metadata per buffer.
pub(crate) struct Arena {
    data: *mut f32,
    layout: Layout,
    stride: usize,
    meta: Box<[CachePadded<UnsafeCell<BufMeta>>]>,
}

// SAFETY: the arena owns its allocation; concurrent access to distinct
// buffers is arranged by the compiler's buffer assignment (a buffer is
// shared only between clusters ordered by dependencies), and ordering is
// carried by the executor's Acquire/Release hand-offs.
unsafe impl Send for Arena {}
// SAFETY: as above.
unsafe impl Sync for Arena {}

impl Arena {
    /// An arena of zeroed, silent, 128-byte-aligned buffers.
    pub(crate) fn new(buffers: usize, stride: usize) -> Self {
        let aligned_stride = stride.max(1).next_multiple_of(CACHE_LINE_FLOATS);
        let total_floats = buffers
            .saturating_mul(aligned_stride)
            .max(CACHE_LINE_FLOATS);
        let bytes = total_floats * std::mem::size_of::<f32>();
        let layout = Layout::from_size_align(bytes, CACHE_LINE_BYTES).expect("arena layout");
        // SAFETY: `bytes > 0` and `CACHE_LINE_BYTES` is a power of two.
        let data = unsafe { alloc_zeroed(layout) }.cast::<f32>();
        if data.is_null() {
            handle_alloc_error(layout);
        }
        let meta = (0..buffers)
            .map(|_| {
                CachePadded::new(UnsafeCell::new(BufMeta {
                    silent: true,
                    zeroed: aligned_stride as u32,
                }))
            })
            .collect();
        Self {
            data,
            layout,
            stride: aligned_stride,
            meta,
        }
    }

    /// Number of buffers.
    #[inline]
    pub(crate) fn buffers(&self) -> usize {
        self.meta.len()
    }

    /// Pointer to the first sample of buffer `b`.
    ///
    /// # Safety
    /// `b < self.buffers()`.
    #[inline]
    pub(crate) unsafe fn ptr(&self, b: u32) -> *mut f32 {
        debug_assert!((b as usize) < self.buffers());
        // SAFETY: b < buffers, so the offset stays inside the allocation.
        unsafe { self.data.add(b as usize * self.stride) }
    }

    /// Buffer `b` as a slice of `frames` samples.
    ///
    /// # Safety
    /// `b < buffers()`, `frames <= stride`, and no thread writes `b` while
    /// the slice lives.
    #[inline]
    pub(crate) unsafe fn read(&self, b: u32, frames: usize) -> &[f32] {
        // SAFETY: forwarded from the caller's contract.
        unsafe { std::slice::from_raw_parts(self.ptr(b), frames) }
    }

    /// Buffer `b` as a mutable slice of `frames` samples.
    ///
    /// # Safety
    /// `b < buffers()`, `frames <= stride`, and the caller has exclusive
    /// access to `b` while the slice lives.
    #[inline]
    #[allow(clippy::mut_from_ref)] // exclusivity is the caller's contract (see Safety)
    pub(crate) unsafe fn write(&self, b: u32, frames: usize) -> &mut [f32] {
        // SAFETY: forwarded from the caller's contract.
        unsafe { std::slice::from_raw_parts_mut(self.write_ptr(b), frames) }
    }

    /// Pointer to buffer `b` for writing: forgets that it is known zero.
    /// Every writable view of a buffer is made through here.
    ///
    /// # Safety
    /// `b < buffers()` and the caller has exclusive access to `b`.
    #[inline]
    pub(crate) unsafe fn write_ptr(&self, b: u32) -> *mut f32 {
        // SAFETY: forwarded.
        unsafe {
            (*self.meta[b as usize].get()).zeroed = 0;
            self.ptr(b)
        }
    }

    /// Zero the first `frames` samples of buffer `b` and mark it silent,
    /// skipping the write when they are already known zero.
    ///
    /// # Safety
    /// `b < buffers()`, `frames <= stride`, and the caller has exclusive
    /// access to `b`.
    #[inline]
    pub(crate) unsafe fn clear(&self, b: u32, frames: usize) {
        // SAFETY: forwarded.
        unsafe {
            let m = &mut *self.meta[b as usize].get();
            if (m.zeroed as usize) < frames {
                std::slice::from_raw_parts_mut(self.ptr(b), frames).fill(0.0);
                m.zeroed = frames as u32;
            }
            m.silent = true;
        }
    }

    /// Whether buffer `b` holds only zeros.
    ///
    /// # Safety
    /// `b < buffers()` and no thread writes the flag concurrently.
    #[inline]
    pub(crate) unsafe fn is_silent(&self, b: u32) -> bool {
        // SAFETY: forwarded.
        unsafe { (*self.meta[b as usize].get()).silent }
    }

    /// Set buffer `b`'s silence flag.
    ///
    /// # Safety
    /// `b < buffers()` and the caller has exclusive access to `b`.
    #[inline]
    pub(crate) unsafe fn set_silent(&self, b: u32, silent: bool) {
        // SAFETY: forwarded.
        unsafe { (*self.meta[b as usize].get()).silent = silent }
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        // SAFETY: `self.data` was allocated with `alloc_zeroed(self.layout)`.
        unsafe {
            dealloc(self.data.cast::<u8>(), self.layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Arena;

    #[test]
    fn clear_skips_only_buffers_nothing_has_written_since() {
        let a = Arena::new(2, 8);
        // SAFETY: single-threaded test, b < 2, frames <= 8.
        unsafe {
            a.write(0, 8).fill(1.0);
            a.clear(0, 8);
            assert!(a.read(0, 8).iter().all(|&x| x == 0.0) && a.is_silent(0));
            // Known zero: a raw poke behind the arena's back is NOT re-zeroed —
            // which is why every writable view goes through write/write_ptr.
            *a.ptr(0) = 5.0;
            a.clear(0, 8);
            assert_eq!(a.read(0, 1)[0], 5.0, "skipped: already known zero");
            // A writable view forgets it, so the next clear zeroes again.
            let _ = a.write_ptr(0);
            a.clear(0, 8);
            assert_eq!(a.read(0, 1)[0], 0.0);
            // A longer block than was cleared is zeroed again.
            a.write(1, 8).fill(2.0);
            a.clear(1, 4);
            a.clear(1, 8);
            assert!(a.read(1, 8).iter().all(|&x| x == 0.0));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Arena;

    #[kani::proof]
    #[kani::unwind(18)]
    fn arena_clear_and_write_zero_invariant() {
        let a = Arena::new(2, 16);
        let b: u32 = kani::any();
        let n1: usize = kani::any();
        let n2: usize = kani::any();
        kani::assume(b < 2 && n1 <= 16 && n2 <= 16);
        // SAFETY: `b < 2` and `n1, n2 <= 16 <= stride`.
        unsafe {
            a.write(b, n1).fill(1.0);
            a.clear(b, n1);
            assert!(a.is_silent(b));
            for i in 0..n1 {
                assert!(a.read(b, n1)[i] == 0.0);
            }
            let _ = a.write_ptr(b);
            a.clear(b, n2);
            assert!(a.is_silent(b));
            for i in 0..n2 {
                assert!(a.read(b, n2)[i] == 0.0);
            }
        }
    }
}
