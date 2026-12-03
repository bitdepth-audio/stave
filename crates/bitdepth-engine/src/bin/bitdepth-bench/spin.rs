//! A synthetic node whose cost is a calibrated busy-wait.

use std::hint::spin_loop;
use std::time::{Duration, Instant};

use bitdepth_engine::{ProcessContext, Processor};

/// Busy-spins for `cost` per block (measured against the monotonic
/// clock, so it is self-calibrating), then writes input + a small DC
/// offset so it is never silent and never idle-skipped.
pub struct SpinNode {
    cost: Duration,
}

impl SpinNode {
    pub fn us(micros: u64) -> Self {
        Self {
            cost: Duration::from_micros(micros),
        }
    }
}

impl Processor for SpinNode {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let start = Instant::now();
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            let out = &mut out[..cx.frames];
            match cx.inputs.get(c) {
                Some(i) => {
                    for (o, x) in out.iter_mut().zip(i.iter()) {
                        *o = *x * 0.5 + 1e-3;
                    }
                }
                None => out.fill(1e-3),
            }
        }
        while start.elapsed() < self.cost {
            spin_loop();
        }
    }
}
