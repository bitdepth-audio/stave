//! The buffer arena: every channel buffer a schedule uses, in one block.

use std::cell::UnsafeCell;

/// `buffers` channel buffers of `stride` floats each, plus a silence flag
/// per buffer (true when the buffer's current contents are all zero).
pub(crate) struct Arena {
    data: *mut f32,
    len: usize,
    stride: usize,
    silent: Box<[UnsafeCell<bool>]>,
    /// Per buffer: how many leading samples are known to be zero because
    /// [`Arena::clear`] wrote them and nothing has had a writable view since.
    /// Lets `clear` skip re-zeroing a buffer that is already zero (an idle
    /// node's outputs, block after block).
    zeroed: Box<[UnsafeCell<u32>]>,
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
        let zeroed = (0..buffers)
            .map(|_| UnsafeCell::new(stride as u32))
            .collect();
        Self {
            data,
            len,
            stride,
            silent,
            zeroed,
        }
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
            *self.zeroed[b as usize].get() = 0;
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
            let known = self.zeroed[b as usize].get();
            if (*known as usize) < frames {
                std::slice::from_raw_parts_mut(self.ptr(b), frames).fill(0.0);
                *known = frames as u32;
            }
            self.set_silent(b, true);
        }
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
