//! Meter tap: passes audio through and records its peak.

use std::sync::Arc;

use crate::{simd, PeakMeter, ProcessContext, Processor};

/// Copies input channel `c` to output channel `c` and records the block's
/// peak into a shared [`PeakMeter`] the UI reads.
pub struct MeterTap {
    meter: Arc<PeakMeter>,
}

impl MeterTap {
    /// A tap writing into `meter`.
    pub fn new(meter: Arc<PeakMeter>) -> Self {
        Self { meter }
    }
}

impl Processor for MeterTap {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let frames = cx.frames;
        let mut peak = 0.0f32;
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            let out = &mut out[..frames];
            match cx.inputs.get(c) {
                Some(input) => {
                    out.copy_from_slice(&input[..frames]);
                    peak = peak.max(simd::peak(out));
                }
                None => out.fill(0.0),
            }
        }
        self.meter.record(peak);
    }
}
