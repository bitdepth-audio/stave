//! Places a signal on chosen device output channels: input `k` goes to
//! output channel `channels[k]` (a mono input feeds every listed channel);
//! the other outputs stay silent. Several places summed into the device
//! output node make the output bus.

use bitdepth_engine::{ProcessContext, Processor};

pub struct Place {
    channels: Vec<usize>,
}

impl Place {
    pub fn new(channels: Vec<usize>) -> Self {
        Place { channels }
    }
}

impl Processor for Place {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        for out in cx.outputs.iter_mut() {
            out[..n].fill(0.0);
        }
        let ins = cx.inputs.len().max(1);
        for (k, &ch) in self.channels.iter().enumerate() {
            if let (Some(out), Some(src)) = (cx.outputs.get_mut(ch), cx.inputs.get(k % ins)) {
                out[..n].copy_from_slice(&src[..n]);
            }
        }
    }
}
