//! A plugin stand-in with real DSP cost: `stages` cascaded biquad
//! low-shelf/peak filters plus a soft clipper, per channel. Roughly what a
//! light channel-strip EQ + saturator costs.

use bitdepth_engine::{ProcessContext, Processor};

pub struct Strip {
    stages: usize,
    /// Per channel, per stage: (b0, b1, b2, a1, a2) and state (z1, z2).
    coef: [f32; 5],
    state: Vec<[f32; 2]>,
    channels: usize,
}

impl Strip {
    pub fn new(stages: usize, channels: usize, sample_rate: f64) -> Self {
        // A gentle +2 dB peak at 2.5 kHz, Q 0.8 (RBJ cookbook).
        let (f, q, gain_db) = (2500.0f64, 0.8f64, 2.0f64);
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * std::f64::consts::PI * f / sample_rate;
        let alpha = w.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        let coef = [
            ((1.0 + alpha * a) / a0) as f32,
            ((-2.0 * w.cos()) / a0) as f32,
            ((1.0 - alpha * a) / a0) as f32,
            ((-2.0 * w.cos()) / a0) as f32,
            ((1.0 - alpha / a) / a0) as f32,
        ];
        Strip {
            stages,
            coef,
            state: vec![[0.0; 2]; stages * channels],
            channels,
        }
    }
}

impl Processor for Strip {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        Some(64)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let [b0, b1, b2, a1, a2] = self.coef;
        let n = cx.frames;
        for c in 0..cx.outputs.len().min(self.channels) {
            let input = cx.inputs[c % cx.inputs.len()];
            let out = &mut cx.outputs[c][..n];
            out.copy_from_slice(&input[..n]);
            for s in 0..self.stages {
                let z = &mut self.state[c * self.stages + s];
                for x in out.iter_mut() {
                    // Transposed direct form II.
                    let y = b0 * *x + z[0];
                    z[0] = b1 * *x - a1 * y + z[1];
                    z[1] = b2 * *x - a2 * y;
                    *x = y;
                }
            }
            for x in out.iter_mut() {
                *x /= 1.0 + x.abs();
            }
        }
    }
}
