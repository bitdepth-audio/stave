//! A channel fader — a track's volume and pan, a send's level, or Main:
//! gain and balance, mono or stereo in, stereo out.
//!
//! Gain and pan come from their automation lanes when those are active
//! (per sample while playing; the value at the playhead while stopped),
//! otherwise from manual parameter events. The gate (mute and solo) is
//! separate, so automation never un-mutes a track. Every change glides
//! over ~5 ms, so nothing clicks.

use bitdepth_engine::automation::LaneReader;
use bitdepth_engine::{EventKind, ProcessContext, Processor};

/// How the gain lane's 0…1 maps to linear gain.
#[derive(Clone, Copy)]
pub enum Law {
    /// The volume fader law.
    Volume,
    /// The send knob law (position²).
    Send,
}

impl Law {
    fn gain(self, norm: f32) -> f32 {
        match self {
            Law::Volume => crate::automation::volume_gain(norm),
            Law::Send => crate::automation::send_gain(norm),
        }
    }
}

/// An automation lane with its per-block value buffer.
struct Auto {
    lane: LaneReader,
    values: Vec<f32>,
}

impl Auto {
    /// This block's values, if the lane drives its parameter now.
    fn block(&mut self, cx: &ProcessContext, sample_rate: f64) -> Option<&[f32]> {
        let n = cx.frames;
        let t = cx.transport;
        let beat = t.beat(sample_rate);
        if t.playing {
            self.lane
                .render(beat, t.beats_per_frame(sample_rate), &mut self.values[..n])
                .then_some(&self.values[..n])
        } else {
            let v = self.lane.value_at(beat)?;
            self.values[..n].fill(v);
            Some(&self.values[..n])
        }
    }
}

pub struct Fader {
    gain: f32,
    pan: f32,
    gate: f32,
    law: Law,
    gain_lane: Option<Auto>,
    pan_lane: Option<Auto>,
    now: [f32; 2],
    coef: f32,
    sample_rate: f64,
}

impl Fader {
    /// Linear gain (param 0).
    pub const GAIN: u32 = 0;
    /// Balance −1…+1 (param 1).
    pub const PAN: u32 = 1;
    /// 1 = audible, 0 = muted or soloed away (param 2).
    pub const GATE: u32 = 2;

    pub fn new(gain: f32, pan: f32, gate: f32, law: Law) -> Self {
        let lr = balance(gain * gate, pan);
        Fader {
            gain,
            pan,
            gate,
            law,
            gain_lane: None,
            pan_lane: None,
            now: lr,
            coef: 1.0,
            sample_rate: 48_000.0,
        }
    }

    /// Drive gain (and pan) from automation lanes.
    pub fn automated(mut self, gain: Option<LaneReader>, pan: Option<LaneReader>) -> Self {
        self.gain_lane = gain.map(|lane| Auto {
            lane,
            values: Vec::new(),
        });
        self.pan_lane = pan.map(|lane| Auto {
            lane,
            values: Vec::new(),
        });
        self
    }
}

fn balance(gain: f32, pan: f32) -> [f32; 2] {
    [gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0)]
}

impl Processor for Fader {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.sample_rate = sample_rate;
        self.coef = 1.0 - (-1.0 / (0.005 * sample_rate)).exp() as f32;
        for a in [&mut self.gain_lane, &mut self.pan_lane]
            .into_iter()
            .flatten()
        {
            a.values = vec![0.0; max_block];
        }
    }

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        if n == 0 {
            return;
        }
        let sr = self.sample_rate;
        let gains = self.gain_lane.as_mut().and_then(|a| a.block(cx, sr));
        let pans = self.pan_lane.as_mut().and_then(|a| a.block(cx, sr));
        if gains.is_none() && pans.is_none() && cx.events.is_empty() {
            let target = balance(self.gain * self.gate, self.pan);
            // Fast path: already bit-identical to target on both channels — skip
            // the silence scan completely (99.9% of steady-state blocks).
            if self.now[0].to_bits() == target[0].to_bits()
                && self.now[1].to_bits() == target[1].to_bits()
            {
                for (c, out) in cx.outputs.iter_mut().enumerate().take(2) {
                    let input = &cx.inputs[c.min(cx.inputs.len() - 1)][..n];
                    let g = self.now[c];
                    if g == 1.0 {
                        out[..n].copy_from_slice(input);
                    } else if g == 0.0 {
                        out[..n].fill(0.0);
                    } else {
                        bitdepth_engine::simd::gain(&mut out[..n], input, g);
                    }
                }
                return;
            }
            let silent = cx
                .inputs
                .iter()
                .all(|x| bitdepth_engine::simd::peak(&x[..n]) == 0.0);
            let coef = if silent { 1.0 } else { self.coef };
            for (c, out) in cx.outputs.iter_mut().enumerate().take(2) {
                let input = &cx.inputs[c.min(cx.inputs.len() - 1)][..n];
                let now = &mut self.now[c];
                let next = *now + (target[c] - *now) * coef;
                if next.to_bits() == now.to_bits() {
                    if *now == 1.0 {
                        out[..n].copy_from_slice(input);
                    } else if *now == 0.0 {
                        out[..n].fill(0.0);
                    } else {
                        bitdepth_engine::simd::gain(&mut out[..n], input, *now);
                    }
                } else {
                    for (dst, src) in out[..n].iter_mut().zip(input) {
                        *now += (target[c] - *now) * coef;
                        *dst = *src * *now;
                    }
                }
            }
            return;
        }
        // Over silence nothing can click: jump straight to the target.
        let silent = cx
            .inputs
            .iter()
            .all(|x| bitdepth_engine::simd::peak(&x[..n]) == 0.0);
        let coef = if silent { 1.0 } else { self.coef };
        let mut ev = cx.events.iter().peekable();
        for i in 0..n {
            while let Some(e) = ev.next_if(|e| e.frame as usize <= i) {
                if let EventKind::Param { index, value } = e.kind {
                    match index {
                        Self::GAIN => self.gain = value as f32,
                        Self::PAN => self.pan = (value as f32).clamp(-1.0, 1.0),
                        Self::GATE => self.gate = value as f32,
                        _ => {}
                    }
                }
            }
            let gain = gains.map_or(self.gain, |g| self.law.gain(g[i]));
            let pan = pans.map_or(self.pan, |p| p[i] * 2.0 - 1.0);
            let target = balance(gain * self.gate, pan);
            for (c, out) in cx.outputs.iter_mut().enumerate().take(2) {
                self.now[c] += (target[c] - self.now[c]) * coef;
                out[i] = cx.inputs[c.min(cx.inputs.len() - 1)][i] * self.now[c];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitdepth_engine::{Event, InlinePool, Transport};

    fn block(f: &mut Fader, input: f32, events: &[Event]) -> f32 {
        let x = vec![input; 64];
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        let ins: [&[f32]; 1] = [&x];
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        let mut cx = ProcessContext {
            inputs: &ins,
            outputs: &mut outs,
            frames: 64,
            events,
            transport: Transport::default(),
            pool: &InlinePool,
        };
        f.process(&mut cx);
        l[0]
    }

    #[test]
    fn a_change_over_silence_is_whole_when_sound_starts() {
        let mut f = Fader::new(1.0, 0.0, 1.0, Law::Volume);
        f.prepare(48_000.0, 64);
        block(
            &mut f,
            0.0,
            &[Event::new(
                0,
                EventKind::Param {
                    index: Fader::GAIN,
                    value: 0.5,
                },
            )],
        );
        assert_eq!(block(&mut f, 1.0, &[]), 0.5, "no glide left over");
    }

    #[test]
    fn a_change_under_sound_glides() {
        let mut f = Fader::new(1.0, 0.0, 1.0, Law::Volume);
        f.prepare(48_000.0, 64);
        let first = block(
            &mut f,
            1.0,
            &[Event::new(
                0,
                EventKind::Param {
                    index: Fader::GAIN,
                    value: 0.5,
                },
            )],
        );
        assert!(first > 0.99, "glides from 1, got {first}");
    }

    #[test]
    fn manual_blocks_match_the_sample_accurate_path_through_a_glide_and_silence() {
        let mut manual = Fader::new(1.0, -0.25, 1.0, Law::Volume);
        let mut reference = Fader::new(1.0, -0.25, 1.0, Law::Volume);
        for f in [&mut manual, &mut reference] {
            f.prepare(44_100.0, 64);
            block(
                f,
                1.0,
                &[Event::new(
                    17,
                    EventKind::Param {
                        index: Fader::GAIN,
                        value: 0.35,
                    },
                )],
            );
        }
        // An ignored event exercises the general, sample-by-sample path.
        let ignored = [Event::new(
            31,
            EventKind::Param {
                index: 99,
                value: 0.0,
            },
        )];
        for i in 0..160 {
            let input = if i == 150 { 0.0 } else { -0.71 };
            assert_eq!(
                block(&mut manual, input, &[]).to_bits(),
                block(&mut reference, input, &ignored).to_bits()
            );
            assert_eq!(
                manual.now.map(f32::to_bits),
                reference.now.map(f32::to_bits)
            );
        }
    }
}
