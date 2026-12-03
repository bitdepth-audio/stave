//! Sum: adds groups of input channels into one output group.

use crate::{simd, ProcessContext, Processor};

/// Treats its inputs as consecutive groups of `channels` channels and
/// writes their sum: `out[c] = Σ_g in[g * channels + c]`.
pub struct Sum {
    channels: usize,
}

impl Sum {
    /// A sum whose groups are `channels` wide.
    pub fn new(channels: usize) -> Self {
        Self {
            channels: channels.max(1),
        }
    }
}

impl Processor for Sum {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let frames = cx.frames;
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            let out = &mut out[..frames];
            let mut first = true;
            let mut idx = c;
            while let Some(input) = cx.inputs.get(idx) {
                if first {
                    out.copy_from_slice(&input[..frames]);
                    first = false;
                } else {
                    simd::add(out, &input[..frames]);
                }
                idx += self.channels;
            }
            if first {
                out.fill(0.0);
            }
        }
    }
}
