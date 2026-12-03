//! Gain: scales each input channel into the matching output channel.

use crate::automation::{Automated, LaneReader};
use crate::{simd, EventKind, ProcessContext, Processor};

/// Multiplies input channel `c` into output channel `c` by one linear
/// gain. A `Param { index: Gain::PARAM_GAIN }` event changes the gain at
/// its exact frame. Outputs with no matching input are zeroed.
///
/// Built with [`Gain::with_automation`], the gain follows an automation
/// lane per sample while the transport plays and the lane is active; the
/// lane's normalized value goes through `map` to a linear gain. Events
/// are ignored for those blocks, and the gain stays at the last automated
/// value when automation stops applying.
pub struct Gain {
    gain: f32,
    sample_rate: f64,
    automation: Option<GainLane>,
}

/// The gain's automation and the map from its normalized value to a
/// linear gain.
struct GainLane {
    values: Automated,
    map: fn(f32) -> f32,
}

impl Gain {
    /// Parameter index of the linear gain.
    pub const PARAM_GAIN: u32 = 0;

    /// A gain stage at `gain` (linear).
    pub fn new(gain: f32) -> Self {
        Self {
            gain,
            sample_rate: 0.0,
            automation: None,
        }
    }

    /// A gain stage at `gain` (linear) whose gain is automated by `lane`,
    /// with `map` turning the lane's normalized value into a linear gain.
    pub fn with_automation(gain: f32, lane: LaneReader, map: fn(f32) -> f32) -> Self {
        Self {
            gain,
            sample_rate: 0.0,
            automation: Some(GainLane {
                values: Automated::new(lane),
                map,
            }),
        }
    }

    /// Current linear gain.
    pub fn gain(&self) -> f32 {
        self.gain
    }
}

impl Processor for Gain {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.sample_rate = sample_rate;
        if let Some(auto) = &mut self.automation {
            auto.values.prepare(max_block);
        }
    }

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let frames = cx.frames;
        if let Some(auto) = &mut self.automation {
            if let Some(values) = auto.values.block(&cx.transport, self.sample_rate, frames) {
                apply_curve(cx, values, auto.map);
                if let Some(&last) = values.last() {
                    self.gain = (auto.map)(last);
                }
                return;
            }
        }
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

/// `out[c][i] = in[c][i] · map(values[i])` over the block.
fn apply_curve(cx: &mut ProcessContext, values: &[f32], map: fn(f32) -> f32) {
    for (c, out) in cx.outputs.iter_mut().enumerate() {
        let out = &mut out[..values.len()];
        match cx.inputs.get(c) {
            Some(input) => {
                for ((o, x), v) in out.iter_mut().zip(input.iter()).zip(values) {
                    *o = *x * map(*v);
                }
            }
            None => out.fill(0.0),
        }
    }
}
