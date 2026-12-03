//! Picks a track's input channels out of the device input bus. A pick
//! that returns from outboard gear reports the round trip as its latency,
//! so the engine delays everything else to match.

use bitdepth_engine::{ProcessContext, Processor};

/// Output `k` copies device input channel `channels[k]` (silence for a
/// channel the device does not have).
pub struct Pick {
    channels: Vec<usize>,
    latency: u32,
}

impl Pick {
    pub fn new(channels: Vec<usize>) -> Self {
        Pick {
            channels,
            latency: 0,
        }
    }

    /// A return from outboard gear, `frames` late.
    pub fn returning(channels: Vec<usize>, frames: u32) -> Self {
        Pick {
            channels,
            latency: frames,
        }
    }
}

impl Processor for Pick {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn latency(&self) -> u32 {
        self.latency
    }

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        for (k, out) in cx.outputs.iter_mut().enumerate() {
            match self.channels.get(k).and_then(|c| cx.inputs.get(*c)) {
                Some(src) => out[..n].copy_from_slice(&src[..n]),
                None => out[..n].fill(0.0),
            }
        }
    }
}
