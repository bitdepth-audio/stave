//! Per-worker scratch that turns buffer indices into channel slices.

use super::Arena;

/// Preallocated slice tables for one worker, so building a processor's
/// `&[&[f32]]` inputs and `&mut [&mut [f32]]` outputs never allocates.
/// Entries are emptied after every step so no reference outlives it.
pub(crate) struct Scratch {
    ins: Vec<&'static [f32]>,
    outs: Vec<&'static mut [f32]>,
}

impl Scratch {
    /// Tables for up to `max_channels` channels each way.
    pub(crate) fn new(max_channels: usize) -> Self {
        Self {
            ins: vec![&[][..]; max_channels],
            outs: (0..max_channels).map(|_| Default::default()).collect(),
        }
    }

    /// Bind buffers `ins`/`outs` of `arena` as slices of `frames` samples.
    ///
    /// # Safety
    /// Every index is a valid buffer, `frames <= stride`, the caller has
    /// exclusive access to `outs` and read access to `ins` for the
    /// returned borrow, and no index appears in both lists. The caller
    /// calls `unbind` before those rights end.
    pub(crate) unsafe fn bind<'a>(
        &'a mut self,
        arena: &Arena,
        ins: &[u32],
        outs: &[u32],
        frames: usize,
    ) -> (&'a [&'a [f32]], &'a mut [&'a mut [f32]]) {
        for (slot, &b) in self.ins.iter_mut().zip(ins) {
            // SAFETY: caller contract; the 'static is never observable — the
            // table is reborrowed at 'a below and emptied by `unbind`.
            *slot = unsafe { std::slice::from_raw_parts(arena.ptr(b), frames) };
        }
        for (slot, &b) in self.outs.iter_mut().zip(outs) {
            // SAFETY: as above, with exclusive access to `b`.
            *slot = unsafe { std::slice::from_raw_parts_mut(arena.write_ptr(b), frames) };
        }
        let (ni, no) = (
            ins.len().min(self.ins.len()),
            outs.len().min(self.outs.len()),
        );
        let outs_ptr = self.outs.as_mut_ptr().cast::<&'a mut [f32]>();
        // SAFETY: `outs_ptr` points at `no` initialised entries of the table,
        // borrowed mutably for 'a through `self`; narrowing the element
        // lifetime from 'static to 'a keeps processors from stashing them.
        let outs = unsafe { std::slice::from_raw_parts_mut(outs_ptr, no) };
        (&self.ins[..ni], outs)
    }

    /// Empty the first `ni`/`no` entries bound by the last `bind`.
    pub(crate) fn unbind(&mut self, ni: usize, no: usize) {
        for s in self.ins.iter_mut().take(ni) {
            *s = &[];
        }
        for s in self.outs.iter_mut().take(no) {
            *s = Default::default();
        }
    }
}
