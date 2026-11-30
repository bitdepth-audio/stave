//! A render tap: a sink node that keeps every stereo frame fed to it.
//! It lives only in a render graph (never in the live one, since it
//! locks and grows a buffer) and always runs, silent input included, so
//! its recording stays frame-aligned with the transport.

use std::sync::{Arc, Mutex};

use bitdepth_engine::{ProcessContext, Processor};

/// What a capture has recorded: left and right.
pub type Recording = Arc<Mutex<[Vec<f32>; 2]>>;

pub struct Capture {
    rec: Recording,
}

impl Capture {
    /// A capture with room for `frames` frames before it grows.
    pub fn new(frames: usize) -> (Capture, Recording) {
        let rec: Recording = Arc::new(Mutex::new([Vec::with_capacity(frames), Vec::with_capacity(frames)]));
        (Capture { rec: rec.clone() }, rec)
    }
}

impl Processor for Capture {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    /// Never idle-skipped: every block is recorded.
    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        let mut rec = self.rec.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (c, side) in rec.iter_mut().enumerate() {
            match cx.inputs.get(c).or(cx.inputs.first()) {
                Some(x) => side.extend_from_slice(&x[..n]),
                None => side.resize(side.len() + n, 0.0),
            }
        }
    }
}
