//! Silence: writes zeros to every output.

use crate::{ProcessContext, Processor};

/// Outputs zeros and ignores its inputs.
#[derive(Default)]
pub struct Silence;

impl Processor for Silence {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}
