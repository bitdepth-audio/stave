//! The buffer arena: every channel buffer a schedule uses, in one block.

use std::cell::UnsafeCell;

/// `buffers` channel buffers of `stride` floats each, plus a silence flag
/// per buffer (true when the buffer's current contents are all zero).
pub(crate) struct Arena {
    data: *mut f32,
    len: usize,
    stride: usize,
    silent: Box<[UnsafeCell<bool>]>,
}

// SAFETY: the arena owns its allocation; concurrent access to distinct
// buffers is arranged by the compiler's buffer assignment (a buffer is
// shared only between clusters ordered by dependencies), and ordering is
// carried by the executor's Acquire/Release hand-offs.
unsafe impl Send for Arena {}
// SAFETY: as above.
unsafe impl Sync for Arena {}

impl Arena {
    /// An arena of zeroed, silent buffers.
    pub(crate) fn new(buffers: usize, stride: usize) -> Self {
        let boxed: Box<[f32]> = vec![0.0; buffers * stride].into_boxed_slice();
        let len = boxed.len();
        let data = Box::into_raw(boxed).cast::<f32>();
        let silent = (0..buffers).map(|_| UnsafeCell::new(true)).collect();
        Self { data, len, stride, silent }
    }

    /// Number of buffers.
    pub(crate) fn buffers(&self) -> usize {
        self.silent.len()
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
        unsafe { std::slice::from_raw_parts_mut(self.ptr(b), frames) }
    }

    /// Whether buffer `b` holds only zeros.
    ///
    /// # Safety
    /// `b < buffers()` and no thread writes the flag concurrently.
    #[inline]
    pub(crate) unsafe fn is_silent(&self, b: u32) -> bool {
        // SAFETY: forwarded.
        unsafe { *self.silent[b as usize].get() }
    }

    /// Set buffer `b`'s silence flag.
    ///
    /// # Safety
    /// `b < buffers()` and the caller has exclusive access to `b`.
    #[inline]
    pub(crate) unsafe fn set_silent(&self, b: u32, silent: bool) {
        // SAFETY: forwarded.
        unsafe { *self.silent[b as usize].get() = silent }
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        // SAFETY: data/len came from Box::into_raw of a Box<[f32]> of len.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.data, self.len)) });
    }
}
