//! Per-worker scratch that turns buffer indices into channel slices.

use super::Arena;

/// Preallocated slice tables for one worker, so building a processor's
/// `&[&[f32]]` inputs and `&mut [&mut [f32]]` outputs never allocates.
/// Entries are filled by [`Scratch::bind`] and emptied when the
/// [`Bound`] it returns is dropped, so no reference outlives its step,
/// a step that panics included.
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
    /// Every index is a valid buffer, `frames <= stride`, no index appears
    /// in both lists, and until the returned [`Bound`] is dropped the
    /// caller has exclusive access to `outs` and read access to `ins`.
    pub(crate) unsafe fn bind(
        &mut self,
        arena: &Arena,
        ins: &[u32],
        outs: &[u32],
        frames: usize,
    ) -> Bound<'_> {
        for (slot, &b) in self.ins.iter_mut().zip(ins) {
            // SAFETY: caller contract; the 'static is never observable:
            // `Bound::io` lends the table at its own lifetime and the
            // `Bound`'s drop empties it.
            *slot = unsafe { std::slice::from_raw_parts(arena.ptr(b), frames) };
        }
        for (slot, &b) in self.outs.iter_mut().zip(outs) {
            // SAFETY: as above, with exclusive access to `b`.
            *slot = unsafe { std::slice::from_raw_parts_mut(arena.write_ptr(b), frames) };
        }
        Bound {
            ins: ins.len().min(self.ins.len()),
            outs: outs.len().min(self.outs.len()),
            scratch: self,
        }
    }
}

/// One step's channel slices, bound in a worker's [`Scratch`]. Dropping
/// it empties the entries it filled, on return and on unwind alike.
pub(crate) struct Bound<'a> {
    scratch: &'a mut Scratch,
    ins: usize,
    outs: usize,
}

impl Bound<'_> {
    /// The step's inputs and outputs.
    pub(crate) fn io(&mut self) -> (&[&[f32]], &mut [&mut [f32]]) {
        let outs = self.scratch.outs.as_mut_ptr().cast::<&mut [f32]>();
        // SAFETY: `outs` points at `self.outs` entries of the table that
        // `bind` filled, borrowed mutably through `self` for the returned
        // lifetime; narrowing the element lifetime from 'static to it
        // keeps processors from stashing them.
        let outs = unsafe { std::slice::from_raw_parts_mut(outs, self.outs) };
        (&self.scratch.ins[..self.ins], outs)
    }
}

impl Drop for Bound<'_> {
    fn drop(&mut self) {
        for s in &mut self.scratch.ins[..self.ins] {
            *s = &[];
        }
        for s in &mut self.scratch.outs[..self.outs] {
            *s = Default::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use super::{Arena, Scratch};

    /// A step that panics while its slices are bound leaves none behind:
    /// they would dangle once the schedule that owns the arena is freed.
    #[test]
    fn a_step_that_panics_leaves_nothing_bound() {
        let arena = Arena::new(3, 16);
        let mut scratch = Scratch::new(4);
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: three distinct buffers of an arena this test owns.
            let mut bound = unsafe { scratch.bind(&arena, &[0], &[1, 2], 16) };
            let (ins, outs) = bound.io();
            assert_eq!((ins.len(), outs.len(), outs[1].len()), (1, 2, 16));
            panic!("the test's step panics");
        }));
        assert!(unwound.is_err());
        assert!(scratch.ins.iter().all(|s| s.is_empty()));
        assert!(scratch.outs.iter().all(|s| s.is_empty()));
    }
}
