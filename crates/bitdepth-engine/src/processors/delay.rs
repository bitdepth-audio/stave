//! Delay: a multichannel integer-sample delay line (what PDC inserts).

use crate::{ProcessContext, Processor};

/// Delays each channel by a whole number of samples.
///
/// The ring is sized at construction; `set_delay` changes the amount
/// without allocating, up to `capacity()`. It reports zero latency: as a
/// PDC node its delay is the compensation, not a new latency.
pub struct Delay {
    lines: Vec<Vec<f32>>,
    mask: usize,
    write: usize,
    delay: usize,
}

impl Delay {
    /// A delay of `delay` samples on `channels` channels.
    pub fn new(channels: usize, delay: usize) -> Self {
        let len = (delay + 1).next_power_of_two();
        Self {
            lines: vec![vec![0.0; len]; channels],
            mask: len - 1,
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

    /// Delay `inputs` into `outputs` for `frames` samples. Missing inputs
    /// read as silence; outputs beyond the line count are zeroed.
    pub fn run(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], frames: usize) {
        let (mask, delay, start) = (self.mask, self.delay, self.write);
        for (c, out) in outputs.iter_mut().enumerate() {
            let Some(line) = self.lines.get_mut(c) else {
                out[..frames].fill(0.0);
                continue;
            };
            let input = inputs.get(c);
            let mut w = start;
            for i in 0..frames {
                line[w] = input.map_or(0.0, |x| x[i]);
                out[i] = line[w.wrapping_sub(delay) & mask];
                w = (w + 1) & mask;
            }
        }
        self.write = (start + frames) & mask;
    }
}

impl Processor for Delay {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        Some(self.delay as u32)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        self.run(cx.inputs, cx.outputs, cx.frames);
    }
}
