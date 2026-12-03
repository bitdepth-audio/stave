//! A render tap: a sink node that spools every stereo frame fed to it to
//! disk (see [`spool`](super::spool)). It lives only in a render graph
//! (never in the live one, since it locks and writes a file) and always
//! runs, silent input included, so its recording stays frame-aligned
//! with the transport.

use std::sync::{Arc, Mutex};

use bitdepth_engine::{ProcessContext, Processor};

use super::spool::{Recording, Spool};

pub struct Capture {
    rec: Recording,
    silence: Vec<f32>,
}

impl Capture {
    pub fn new() -> (Capture, Recording) {
        let rec: Recording = Arc::new(Mutex::new(Spool::new()));
        (
            Capture {
                rec: rec.clone(),
                silence: Vec::new(),
            },
            rec,
        )
    }
}

impl Processor for Capture {
    fn prepare(&mut self, _sample_rate: f64, max_block: usize) {
        self.silence = vec![0.0; max_block];
    }

    /// Never idle-skipped: every block is recorded.
    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        if self.silence.len() < n {
            self.silence.resize(n, 0.0);
        }
        let side = |c: usize| cx.inputs.get(c).or(cx.inputs.first()).map(|x| &x[..n]);
        let (l, r) = (
            side(0).unwrap_or(&self.silence[..n]),
            side(1).unwrap_or(&self.silence[..n]),
        );
        self.rec
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(l, r);
    }
}
