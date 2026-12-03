//! Preallocated deinterleaved scratch: one contiguous allocation, channel
//! `c` at `[c * capacity, c * capacity + frames)`. Sized once at open so
//! the IOProc never allocates.

#[derive(Debug)]
pub(crate) struct Planar {
    data: Vec<f32>,
    channels: usize,
    capacity: usize,
}

impl Planar {
    pub(crate) fn new(channels: usize, capacity: usize) -> Self {
        Self {
            data: vec![0.0; channels * capacity],
            channels,
            capacity,
        }
    }

    pub(crate) fn channels(&self) -> usize {
        self.channels
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    /// Channel `ch`'s first `frames` samples. Panics if `ch` is out of
    /// range; `frames` is clamped to capacity.
    pub(crate) fn channel(&self, ch: usize, frames: usize) -> &[f32] {
        assert!(ch < self.channels, "channel {ch} of {}", self.channels);
        let start = ch * self.capacity;
        &self.data[start..start + frames.min(self.capacity)]
    }

    pub(crate) fn channel_mut(&mut self, ch: usize, frames: usize) -> &mut [f32] {
        assert!(ch < self.channels, "channel {ch} of {}", self.channels);
        let start = ch * self.capacity;
        &mut self.data[start..start + frames.min(self.capacity)]
    }

    /// Every channel's first `frames` samples as disjoint mutable slices,
    /// in order (no allocation: chunks of the one buffer).
    pub(crate) fn channels_mut(&mut self, frames: usize) -> impl Iterator<Item = &mut [f32]> {
        let n = frames.min(self.capacity);
        self.data
            .chunks_exact_mut(self.capacity.max(1))
            .take(self.channels)
            .map(move |c| &mut c[..n])
    }

    /// Zeroes the first `frames` of every channel.
    pub(crate) fn clear(&mut self, frames: usize) {
        for ch in 0..self.channels {
            self.channel_mut(ch, frames).fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_disjoint_and_clamped() {
        let mut p = Planar::new(2, 4);
        p.channel_mut(0, 4).copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
        p.channel_mut(1, 2).fill(9.0);
        assert_eq!(p.channel(0, 4), &[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(p.channel(1, 99), &[9.0, 9.0, 0.0, 0.0]);
        p.clear(3);
        assert_eq!(p.channel(0, 4), &[0.0, 0.0, 0.0, 4.0]);
    }
}
