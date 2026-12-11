//! A session shaped like the ones Bloom builds (`tools/bitdepth-daw`'s
//! graph): per track a clip into a junction, two inserts, a strip, an
//! automated fader and a meter; a send fader for each send that is up; sub
//! buses and returns with their own chains; a main bus with a strip, a
//! look-ahead limiter and a meter. One insert in eight reports latency,
//! so delay compensation is in play on every other path.
//!
//! Every processor is deterministic arithmetic (no clock), so a run costs
//! the same instructions every time: the wall-clock bench and the
//! instruction-count gate (`benches/blocks.rs`) run the same graph.

use bitdepth_engine::automation::{Automated, Lane, LaneWriter, Point};
use std::sync::Arc;

use bitdepth_engine::{simd, Processor};
use bitdepth_engine::{Delay, Gain, GraphDesc, MeterTap, NodeId, PeakMeter, ProcessContext};

/// Latency of the look-ahead inserts and of the main limiter, samples.
const LOOKAHEAD: u32 = 48;

/// The session's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub tracks: usize,
    pub buses: usize,
    pub returns: usize,
    /// One-pole stages a channel of a light insert or strip (an EQ, a
    /// compressor) and of the heavy insert one track in eight carries (an
    /// amp, a reverb). 0: a copy, so what is left is the engine.
    pub light: usize,
    pub heavy: usize,
    /// Every clip plays silence: the stopped session, idle-skipped.
    pub silent: bool,
    /// One-pole stages a channel every clip runs in the block a beat
    /// starts in, all tracks on the same beat: synths starting notes
    /// together, the block whose work lines up on one thread when the
    /// pool is asleep. 0: none.
    pub burst: usize,
}

impl Session {
    /// `tracks` tracks, a sub bus per 8 and 4 returns.
    pub fn new(tracks: usize, light: usize, heavy: usize) -> Self {
        Self {
            tracks,
            buses: tracks / 8,
            returns: 4,
            light,
            heavy,
            silent: false,
            burst: 0,
        }
    }

    /// Build the graph (node 1 is the output) and the lane writers that
    /// keep its automation alive.
    pub fn build(self) -> (GraphDesc, Vec<LaneWriter>) {
        let mut b = Builder {
            g: GraphDesc::new(),
            next: 100,
            lanes: Vec::new(),
            session: self,
        };
        let main = b.channel(None, 1, false);
        b.g.set_output(main.out);
        let buses: Vec<Channel> = (0..self.buses).map(|_| b.channel(None, 1, false)).collect();
        let returns: Vec<Channel> = (0..self.returns)
            .map(|_| b.channel(None, 1, false))
            .collect();
        for c in buses.iter().chain(&returns) {
            b.g.connect(c.out, main.junction);
        }
        for t in 0..self.tracks {
            let clip = b.id();
            b.g.add(clip, 0, 2, Clip::new(t as u32, self.silent, self.burst));
            // Every other fader rides automation.
            let c = b.channel(Some(t), 2, t % 2 == 0);
            b.g.connect(clip, c.junction);
            // Half the tracks go to a sub bus, half straight to main.
            let to = match buses.get(t / 8) {
                Some(bus) if t % 2 == 0 => bus.junction,
                _ => main.junction,
            };
            b.g.connect(c.out, to);
            // The sends that are up, one in four: as in Bloom's graph, a
            // send that is off is no node.
            for (r, ret) in returns.iter().enumerate() {
                if (t + r) % 4 != 0 {
                    continue;
                }
                let send = b.id();
                b.g.add(send, 2, 2, Fader::new(0.5, None));
                b.g.connect(c.fader, send).connect(send, ret.junction);
            }
        }
        (b.g, b.lanes)
    }
}

/// The nodes of one channel other nodes connect to.
struct Channel {
    junction: NodeId,
    fader: NodeId,
    out: NodeId,
}

struct Builder {
    g: GraphDesc,
    next: u64,
    lanes: Vec<LaneWriter>,
    session: Session,
}

impl Builder {
    fn id(&mut self) -> NodeId {
        self.next += 1;
        NodeId(self.next)
    }

    /// Junction → `inserts` inserts → strip → fader → meter. Track `t`
    /// (when it is one) decides which inserts are heavy or look ahead.
    /// The main bus is the channel whose meter is node 1.
    fn channel(&mut self, track: Option<usize>, inserts: usize, automated: bool) -> Channel {
        let main = self.g.nodes.is_empty();
        let junction = self.id();
        self.g.add(junction, 2, 2, Gain::new(1.0));
        let mut last = junction;
        for k in 0..inserts {
            let id = self.id();
            let heavy = k == 0 && track.is_some_and(|t| t % 8 == 3);
            let latency = match track {
                Some(t) if k == 1 && t % 8 == 5 => LOOKAHEAD,
                None if main => LOOKAHEAD,
                _ => 0,
            };
            let stages = if heavy {
                self.session.heavy
            } else {
                self.session.light
            };
            self.g
                .add(id, 2, 2, Insert::new(stages, latency))
                .connect(last, id);
            last = id;
        }
        let strip = self.id();
        self.g
            .add(strip, 2, 2, Insert::new(self.session.light, 0))
            .connect(last, strip);
        let fader = self.id();
        let lane = automated.then(|| {
            let (mut w, r) = Lane::new(RAMPS + 1);
            let points: Vec<Point> = (0..=RAMPS)
                .map(|i| Point::linear(i as f64, if i % 2 == 0 { 0.4 } else { 0.9 }))
                .collect();
            w.publish(&points).expect("a sorted, in-range lane");
            self.lanes.push(w);
            Automated::new(r)
        });
        self.g
            .add(fader, 2, 2, Fader::new(0.7, lane))
            .connect(strip, fader);
        let out = if main { NodeId(1) } else { self.id() };
        self.g
            .add(out, 2, 2, MeterTap::new(Arc::new(PeakMeter::new())))
            .connect(fader, out);
        Channel {
            junction,
            fader,
            out,
        }
    }
}

/// Beats of automation ramps (one a beat, up and down): 34 minutes at
/// 120 bpm, far past any run.
const RAMPS: usize = 4096;

/// Frames from one beat to the next: 120 bpm at 48 kHz.
const BEAT: u64 = 24_000;

/// A clip: a triangle wave, a different phase per track, or silence;
/// with `burst` one-pole stages run over the block each beat starts in.
struct Clip {
    phase: u32,
    silent: bool,
    burst: Vec<[f32; 2]>,
    /// Frames played, the same on every track: the beats line up.
    played: u64,
}

impl Clip {
    fn new(track: u32, silent: bool, burst: usize) -> Self {
        Self {
            phase: track.wrapping_mul(37),
            silent,
            burst: vec![[0.0; 2]; burst],
            played: 0,
        }
    }
}

impl Processor for Clip {
    fn prepare(&mut self, _: f64, _: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        let beat =
            !self.burst.is_empty() && self.played.div_ceil(BEAT) * BEAT < self.played + n as u64;
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            if self.silent {
                out[..n].fill(0.0);
                continue;
            }
            for (i, o) in out[..n].iter_mut().enumerate() {
                let p = (self.phase.wrapping_add(i as u32) & 255) as f32;
                *o = (p - 127.5).abs() * (1.0 / 512.0) - 0.125;
            }
            if beat && c < 2 {
                for x in &mut out[..n] {
                    let mut y = *x;
                    for s in &mut self.burst {
                        s[c] += 0.5 * (y - s[c]);
                        y = s[c];
                    }
                    *x = y;
                }
            }
        }
        self.phase = self.phase.wrapping_add(n as u32);
        self.played += n as u64;
    }
}

/// A hosted plug-in: `stages` one-pole low-passes in series on each
/// channel (none: a copy, with no tail), behind `latency` samples of
/// look-ahead that it reports.
struct Insert {
    state: Vec<[f32; 2]>,
    line: Option<Delay>,
    latency: u32,
}

impl Insert {
    fn new(stages: usize, latency: u32) -> Self {
        Self {
            state: vec![[0.0; 2]; stages],
            line: (latency > 0).then(|| Delay::new(2, latency as usize)),
            latency,
        }
    }
}

impl Processor for Insert {
    fn prepare(&mut self, _: f64, _: usize) {}

    fn latency(&self) -> u32 {
        self.latency
    }

    fn tail(&self) -> Option<u32> {
        self.state.is_empty().then_some(self.latency)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        match self.line.as_mut() {
            Some(line) => line.run(cx.inputs, cx.outputs, n),
            None => {
                for (out, input) in cx.outputs.iter_mut().zip(cx.inputs) {
                    out[..n].copy_from_slice(&input[..n]);
                }
            }
        }
        if self.state.is_empty() {
            return;
        }
        for (c, out) in cx.outputs.iter_mut().enumerate().take(2) {
            for x in &mut out[..n] {
                let mut y = *x;
                for s in &mut self.state {
                    s[c] += 0.5 * (y - s[c]);
                    y = s[c];
                }
                *x = y;
            }
        }
    }
}

/// A channel fader or a send: a gain, per sample from its automation
/// lane while one plays, as `tools/bitdepth-daw`'s fader does.
struct Fader {
    gain: f32,
    lane: Option<Automated>,
    sample_rate: f64,
}

impl Fader {
    fn new(gain: f32, lane: Option<Automated>) -> Self {
        Self {
            gain,
            lane,
            sample_rate: 48_000.0,
        }
    }
}

impl Processor for Fader {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.sample_rate = sample_rate;
        if let Some(a) = self.lane.as_mut() {
            a.prepare(max_block);
        }
    }

    fn tail(&self) -> Option<u32> {
        Some(0)
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        let gains = self
            .lane
            .as_mut()
            .and_then(|a| a.block_or_held(&cx.transport, self.sample_rate, n));
        for (out, input) in cx.outputs.iter_mut().zip(cx.inputs) {
            match gains {
                Some(g) => {
                    for ((o, x), g) in out[..n].iter_mut().zip(&input[..n]).zip(g) {
                        *o = *x * *g;
                    }
                }
                None if self.gain == 0.0 => out[..n].fill(0.0),
                None => simd::gain(&mut out[..n], &input[..n], self.gain),
            }
        }
    }
}
