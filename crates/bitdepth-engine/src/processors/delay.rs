//! Delay: a multichannel integer-sample delay line (what PDC inserts).

/// Delays each channel by a whole number of samples.
///
/// The ring is sized at construction; `set_delay` changes the amount
/// without allocating, up to `capacity()`.
pub struct Delay {
    buf: Vec<f32>,
    channels: usize,
    stride: usize,
    mask: usize,
    write: usize,
    delay: usize,
}

impl Delay {
    /// A delay of `delay` samples on `channels` channels.
    pub fn new(channels: usize, delay: usize) -> Self {
        let stride = (delay + 1).next_power_of_two();
        Self {
            buf: vec![0.0; channels * stride],
            channels,
            stride,
            mask: stride - 1,
            write: 0,
            delay,
        }
    }

    /// Largest delay `set_delay` accepts.
    pub fn capacity(&self) -> usize {
        self.mask
    }

    /// Current delay in samples.
    pub fn delay(&self) -> usize {
        self.delay
    }

    /// Change the delay, clamped to `capacity()`. Never allocates.
    pub fn set_delay(&mut self, delay: usize) {
        self.delay = delay.min(self.mask);
    }

    /// Forget everything written: the line reads as silence again. Never
    /// allocates.
    pub fn clear(&mut self) {
        self.buf.fill(0.0);
        self.write = 0;
    }

    /// Delay `inputs` into `outputs` for `frames` samples. Missing inputs
    /// read as silence; outputs beyond the line count are zeroed.
    pub fn run(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize) {
        let (stride, mask, d, w) = (self.stride, self.mask, self.delay, self.write);
        if frames == 0 {
            return;
        }
        let read_base = w.wrapping_sub(d) & mask;
        let head = frames.min(d);
        let r_first = (stride - read_base).min(head);
        let r_second = head - r_first;
        let take = frames.min(stride);
        let skip = frames - take;
        let w_base = (w + skip) & mask;
        let w_first = (stride - w_base).min(take);
        let w_second = take - w_first;

        for (c, out) in outputs.iter_mut().enumerate() {
            if c >= self.channels {
                out[..frames].fill(0.0);
                continue;
            }
            let line = &mut self.buf[c * stride..(c + 1) * stride];
            if head > 0 {
                out[..r_first].copy_from_slice(&line[read_base..read_base + r_first]);
                if r_second > 0 {
                    out[r_first..head].copy_from_slice(&line[..r_second]);
                }
            }
            if let Some(&src) = inputs.get(c) {
                if frames > d {
                    out[d..frames].copy_from_slice(&src[..frames - d]);
                }
                let src_tail = &src[skip..frames];
                line[w_base..w_base + w_first].copy_from_slice(&src_tail[..w_first]);
                if w_second > 0 {
                    line[..w_second].copy_from_slice(&src_tail[w_first..]);
                }
            } else {
                if frames > d {
                    out[d..frames].fill(0.0);
                }
                line[w_base..w_base + w_first].fill(0.0);
                if w_second > 0 {
                    line[..w_second].fill(0.0);
                }
            }
        }
        self.write = (w + frames) & mask;
    }
}

#[cfg(test)]
mod tests {
    use super::Delay;

    /// Against a plain history of the input, over lines of 16 and of 4
    /// samples and blocks shorter than the line, as long, and several
    /// times longer (what PDC runs: a few samples of delay at a device
    /// block of 64).
    #[test]
    fn delay_matches_reference_across_delays_and_block_sizes() {
        for (capacity, delays) in [(8usize, &[0usize, 1, 3, 7, 8][..]), (3, &[0, 1, 2, 3])] {
            for &delay in delays {
                for frames in [1usize, 3, 4, 5, 8, 12, 16, 17, 64] {
                    let mut d = Delay::new(2, capacity);
                    d.set_delay(delay);
                    let mut hist = Vec::new();
                    for blk in 0..4usize {
                        let in_l: Vec<f32> =
                            (0..frames).map(|i| (blk * frames + i + 1) as f32).collect();
                        let in_r: Vec<f32> = in_l.iter().map(|v| -v).collect();
                        let mut out_l = vec![0.0f32; frames];
                        let mut out_r = vec![0.0f32; frames];
                        d.run(&[&in_l, &in_r], &mut [&mut out_l, &mut out_r], frames);
                        for i in 0..frames {
                            hist.push(in_l[i]);
                            let idx = hist.len().checked_sub(1 + delay);
                            let expected = idx.map_or(0.0, |k| hist[k]);
                            assert_eq!(
                                out_l[i], expected,
                                "capacity={capacity} delay={delay} frames={frames} blk={blk} i={i}"
                            );
                            assert_eq!(out_r[i], -expected);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Delay;

    #[kani::proof]
    #[kani::unwind(18)]
    fn delay_run_matches_exact_sample_shift() {
        let delay: usize = kani::any();
        let frames: usize = kani::any();
        kani::assume(delay <= 8 && frames <= 16);
        let mut d = Delay::new(1, 8);
        d.set_delay(delay);
        let mut src = [0.0f32; 16];
        for i in 0..frames {
            src[i] = (i + 1) as f32;
        }
        // On the heap: Kani 0.68 (CBMC 6.11) drops a `copy_from_slice`
        // into a stack array's `[start..end]` when `start` is symbolic and
        // `end` short of the array's end, and would report the shift wrong.
        let mut out = vec![0.0f32; 16];
        d.run(&[&src[..frames]], &mut [&mut out[..frames]], frames);
        for i in 0..frames {
            let expected = if i >= delay { src[i - delay] } else { 0.0 };
            assert!(out[i] == expected);
        }
    }

    /// The same over a line of 4 samples, so a block of up to 16 is up to
    /// four times longer than the line and only its tail is kept.
    #[kani::proof]
    #[kani::unwind(18)]
    fn delay_run_longer_than_its_line_matches_exact_sample_shift() {
        let delay: usize = kani::any();
        let frames: usize = kani::any();
        kani::assume(delay <= 3 && frames <= 16);
        let mut d = Delay::new(1, 3);
        d.set_delay(delay);
        let mut src = [0.0f32; 16];
        for i in 0..frames {
            src[i] = (i + 1) as f32;
        }
        // On the heap, for Kani's sake (above).
        let mut out = vec![0.0f32; 16];
        d.run(&[&src[..frames]], &mut [&mut out[..frames]], frames);
        for i in 0..frames {
            let expected = if i >= delay { src[i - delay] } else { 0.0 };
            assert!(out[i] == expected);
        }
    }
}
