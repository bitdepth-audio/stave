//! Gain: scales each input channel into the matching output channel.

use crate::{simd, EventKind, ProcessContext, Processor};

/// Multiplies input channel `c` into output channel `c` by one linear
/// gain. A `Param { index: Gain::PARAM_GAIN }` event changes the gain at
/// its exact frame. Outputs with no matching input are zeroed.
pub struct Gain {
    gain: f32,
}

impl Gain {
    /// Parameter index of the linear gain.
    pub const PARAM_GAIN: u32 = 0;

    /// A gain stage at `gain` (linear).
    pub fn new(gain: f32) -> Self {
        Self { gain }
    }

    /// Current linear gain.
    pub fn gain(&self) -> f32 {
        self.gain
    }
}

impl Processor for Gain {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let frames = cx.frames;
        let mut start = 0;
        for ev in cx.events {
            let at = (ev.frame as usize).min(frames);
            if at > start {
                apply(cx, start, at, self.gain);
                start = at;
            }
            if let EventKind::Param {
                index: Self::PARAM_GAIN,
                value,
            } = ev.kind
            {
                self.gain = value as f32;
            }
        }
        if start < frames {
            apply(cx, start, frames, self.gain);
        }
    }
}

fn apply(cx: &mut ProcessContext, from: usize, to: usize, gain: f32) {
    for (c, out) in cx.outputs.iter_mut().enumerate() {
        let out = &mut out[from..to];
        match cx.inputs.get(c) {
            Some(input) => simd::gain(out, &input[from..to], gain),
            None => out.fill(0.0),
        }
    }
}
