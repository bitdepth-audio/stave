//! A channel fader — a track's volume and pan, a send's level, or Main:
//! gain and balance, mono or stereo in, stereo out.
//!
//! Gain and pan come from their automation lanes when those are active
//! (per sample while playing; the value at the playhead while stopped),
//! otherwise from manual parameter events. The gate (mute and solo) is
//! separate, so automation never un-mutes a track. Every change glides
//! over ~5 ms, so nothing clicks.

use bitdepth_engine::automation::{Automated, LaneReader};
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

pub struct Fader {
    gain: f32,
    pan: f32,
    gate: f32,
    law: Law,
    gain_lane: Option<Automated>,
    pan_lane: Option<Automated>,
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

    /// Start at silence and glide to the gain it was made with: for a
    /// fader that joins a signal already playing.
    pub fn from_silence(mut self) -> Self {
        self.now = [0.0; 2];
        self
    }

    /// Drive gain (and pan) from automation lanes.
    pub fn automated(mut self, gain: Option<LaneReader>, pan: Option<LaneReader>) -> Self {
        self.gain_lane = gain.map(Automated::new);
        self.pan_lane = pan.map(Automated::new);
        self
    }
}

fn balance(gain: f32, pan: f32) -> [f32; 2] {
    [gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0)]
}

/// Whether every value of a lane's block is the first one, bit for bit.
fn flat(values: &[f32]) -> bool {
    values.iter().all(|v| v.to_bits() == values[0].to_bits())
}

/// `out = input · gain` for a gain that holds over the block. A manual
/// gain of exactly 1 copies and one of exactly 0 writes zeros; a gain
/// from a lane always multiplies, as the sample-by-sample path does (a
/// negative sample times 0 is −0).
fn scale(out: &mut [f32], input: &[f32], gain: f32, manual: bool) {
    if manual && gain == 1.0 {
        out.copy_from_slice(input);
    } else if manual && gain == 0.0 {
        out.fill(0.0);
    } else {
        bitdepth_engine::simd::gain(out, input, gain);
    }
}

impl Processor for Fader {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.sample_rate = sample_rate;
        self.coef = 1.0 - (-1.0 / (0.005 * sample_rate)).exp() as f32;
        for a in [&mut self.gain_lane, &mut self.pan_lane]
            .into_iter()
            .flatten()
        {
            a.prepare(max_block);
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
        let (t, sr) = (cx.transport, self.sample_rate);
        let gains = self
            .gain_lane
            .as_mut()
            .and_then(|a| a.block_or_held(&t, sr, n));
        let pans = self
            .pan_lane
            .as_mut()
            .and_then(|a| a.block_or_held(&t, sr, n));
        // A lane that holds one value over the block (stopped, or a flat
        // stretch of the song) is one target, as a manual value is: the
        // law is applied once, not per sample.
        let manual = gains.is_none() && pans.is_none();
        if cx.events.is_empty() && (manual || (gains.is_none_or(flat) && pans.is_none_or(flat))) {
            let gain = gains.map_or(self.gain, |g| self.law.gain(g[0]));
            let pan = pans.map_or(self.pan, |p| p[0] * 2.0 - 1.0);
            let target = balance(gain * self.gate, pan);
            // Fast path: already bit-identical to target on both channels — skip
            // the silence scan completely (99.9% of steady-state blocks).
            if manual
                && self.now[0].to_bits() == target[0].to_bits()
                && self.now[1].to_bits() == target[1].to_bits()
            {
                for (c, out) in cx.outputs.iter_mut().enumerate().take(2) {
                    let input = &cx.inputs[c.min(cx.inputs.len() - 1)][..n];
                    scale(&mut out[..n], input, self.now[c], true);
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
                    scale(&mut out[..n], input, *now, manual);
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
            harmony: None,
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

    /// One block at `transport`, both sides, as bits.
    fn bits(f: &mut Fader, input: &[f32], events: &[Event], transport: Transport) -> Vec<u32> {
        let n = input.len();
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let ins: [&[f32]; 1] = [input];
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        f.process(&mut ProcessContext {
            inputs: &ins,
            outputs: &mut outs,
            frames: n,
            events,
            transport,
            harmony: None,
            pool: &InlinePool,
        });
        l.iter().chain(&r).map(|x| x.to_bits()).collect()
    }

    /// A lane that holds one value over a block takes the block path; one
    /// that moves takes the sample-by-sample path. The two agree bit for
    /// bit: stopped (the lane held at the playhead), playing through a
    /// flat stretch, a ramp, a jump and the flat stretch after it, over
    /// sound, silence and negative samples, a gain lane at 0 included
    /// (−0 where a negative sample meets it), with and without a pan lane.
    #[test]
    fn a_flat_lane_block_matches_the_sample_accurate_path_bit_for_bit() {
        use bitdepth_engine::automation::{Lane, Point};
        const N: usize = 64;
        let points = [
            Point::linear(0.0, 0.8),
            Point::linear(0.02, 0.8),
            Point::linear(0.05, 0.3),
            Point::linear(0.05, 0.0),
            Point::linear(0.09, 0.0),
            Point::linear(0.09, 0.6),
        ];
        let pan_points = [Point::linear(0.0, 0.25), Point::linear(0.04, 0.25)];
        for with_pan in [false, true] {
            let mut lanes = Vec::new();
            let mut fader = || {
                let (mut gain, gain_reader) = Lane::new(8);
                gain.publish(&points).unwrap();
                let (mut pan, pan_reader) = Lane::new(8);
                pan.publish(&pan_points).unwrap();
                lanes.push((gain, pan));
                let mut f = Fader::new(1.0, 0.1, 1.0, Law::Volume)
                    .automated(Some(gain_reader), with_pan.then_some(pan_reader));
                f.prepare(48_000.0, N);
                f
            };
            let (mut block, mut reference) = (fader(), fader());
            // An ignored event sends the reference down the sample-by-sample path.
            let ignored = [Event::new(
                0,
                EventKind::Param {
                    index: 99,
                    value: 0.0,
                },
            )];
            let input = |i: usize| -> Vec<f32> {
                (0..N)
                    .map(|k| match i % 7 {
                        3 => 0.0,
                        _ => ((i * N + k) as f32 * 0.37).sin() * 0.8,
                    })
                    .collect()
            };
            let mut compare = |i: usize, transport: Transport| {
                let x = input(i);
                assert_eq!(
                    bits(&mut block, &x, &[], transport),
                    bits(&mut reference, &x, &ignored, transport),
                    "block {i}, pan lane {with_pan}, {transport:?}"
                );
                assert_eq!(block.now.map(f32::to_bits), reference.now.map(f32::to_bits));
            };
            // 0.1 beats at 120 bpm and 48 kHz is 2,400 frames: 40 blocks
            // cross every segment of the lane, then 20 more hold its end.
            for i in 0..60 {
                let transport = Transport {
                    playing: true,
                    position: (i * N) as u64,
                    ..Transport::default()
                };
                compare(i, transport);
            }
            // Stopped: held at the playhead, in the ramp and at the zero.
            for (i, position) in [(60, 1_000u64), (61, 1_000), (62, 1_500), (63, 1_500)] {
                let transport = Transport {
                    playing: false,
                    position,
                    ..Transport::default()
                };
                compare(i, transport);
            }
        }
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
