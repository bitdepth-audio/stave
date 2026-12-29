//! The session as an engine graph.
//!
//! ```text
//! device in ─ input ─┬─ pick ─ [record tap] ─┐            (armed / monitored)
//!                    └─ input meter          ├─ junction ─[insert: place → device out … device in → return]─ fader ─ meter ─┐
//!                       clips (playlist) ────┘       │ (pre)                                          │ (post)          │
//!                                                    └─ send ───────────────────────────────────── send ─→ return junction
//! track meters → main fader → main meter → place(main outs) ─┐
//! tracks with their own output port → place(port) ───────────┼─ device out (every channel)
//! metronome → main fader;  connection scanner (while it runs) ┘
//! ```
//!
//! Node ids are stable, so a rebuild keeps each running processor (fader
//! glide, clip position, plugin state) and only new or changed nodes get
//! fresh processors. A node that is one per track has a fixed id (track
//! id + role); a node whose processor is built from more than that (its
//! channels, its latency, its clips) is named by a key holding them and gets
//! its id from [`Ids`], so different content is always a different node.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bitdepth_engine::automation::{Lane, LaneReader, LaneWriter};
use bitdepth_engine::{Gain, GraphDesc, MeterTap, NodeId, PeakMeter, Processor, RecordTap};

use crate::automation::MAX_POINTS;
use crate::media::Library;
use crate::prefs::IoSetup;
use crate::processors::{
    Fader, Law, Metronome, Pick, Place, Playlist, Region, ScanReport, Scanner,
};
use crate::session::{gain, Kind, Monitor, PluginInput, Track};

mod ids;

pub use ids::{fader, meter, plugin, strip_node, track_of, Ids};
use ids::{junction, main_mix, pair_node, Made};
pub use ids::{INPUT, INPUT_METER, MAIN, MAIN_METER, METRONOME, OUTPUT, PROBE, SCANNER};

/// Everything a rebuild reads.
pub struct Build<'a> {
    /// Inserts left out of the path (low-latency monitoring), as if bypassed.
    pub skip: &'a HashSet<u32>,
    pub tracks: &'a [Track],
    pub main_db: f32,
    pub input_channels: usize,
    pub output_channels: usize,
    /// This device's ports.
    pub io: &'a IoSetup,
    /// The device's reported round trip, frames (for inserts with no measured one).
    pub round_trip: u32,
    /// A connection scan in progress.
    pub scan: Option<Arc<ScanReport>>,
    /// A hardware capture: whether one runs, and its processor if it has
    /// not joined the graph yet (taken as placed).
    pub probing: bool,
    pub probe: Option<crate::processors::Probe>,
    /// Plugin processors just opened, by insert uid (taken as placed).
    pub plugins: &'a mut HashMap<u32, Box<dyn bitdepth_engine::Processor>>,
    pub sample_rate: f64,
    /// Metronome on, beats per bar and note value.
    pub metronome: (bool, u32, u32),
    /// Loaded audio files, and the tempo that places clips (beats) in time.
    pub media: &'a Library,
    pub tempo: f64,
    /// The running take: its number and the taps not yet in the engine.
    pub take: Option<(u32, &'a mut HashMap<u32, RecordTap>)>,
    /// The transport is playing back (not recording): armed Auto tracks
    /// play their clips instead of the input, so takes can be heard and comped.
    pub playback: bool,
    /// Nodes already running in the engine (kept, not replaced).
    pub running: &'a HashSet<NodeId>,
    /// The ids of the nodes named by what they are built from.
    pub ids: &'a mut Ids,
    /// Meters by node, filled for new meter nodes.
    pub meters: &'a mut HashMap<NodeId, Arc<PeakMeter>>,
    /// Automation lane writers by (fader node, 0 = gain / 1 = pan), filled
    /// for new faders.
    pub lanes: &'a mut HashMap<(NodeId, u8), LaneWriter>,
    /// Parameter-driven channel strip controls kept across rebuilds.
    pub strips: Option<&'a mut HashMap<NodeId, crate::channel_strip::StripControl>>,
    /// An offline render's taps: with them the graph records those points,
    /// and leaves out input monitoring and the metronome.
    pub taps: Option<&'a mut crate::export::Taps>,
}

/// Whether a track hears its input now: always with In; with Auto while
/// it is armed, except during playback, when it plays its clips (Auto
/// Input, as in Pro Tools and Studio One: hear yourself when stopped and
/// while recording, hear your takes when you play them back).
pub fn monitoring(t: &Track, playback: bool) -> bool {
    // An armed track with nothing recorded yet keeps its input on playback
    // too, so you can play along before the first take.
    t.kind == Kind::Audio
        && (t.monitor == Monitor::In
            || (t.monitor == Monitor::Auto && t.arm && (!playback || t.clips.is_empty())))
}

/// Who is soloed, for solo-in-place: soloing a track keeps its sends
/// (and so its returns, including chained bus returns) audible; soloing a
/// return keeps every send into it and any downstream returns it feeds
/// audible. Groups as in Ableton: soloing a group solos everything in it,
/// and soloing a track keeps the groups it plays through audible.
#[derive(Clone)]
pub struct Solo<'a> {
    all: &'a [Track],
    tracks: bool,
    returns: bool,
    downstream_returns: Vec<u32>,
    /// Soloed by a group above them, or a group kept open for a soloed
    /// track inside it.
    implied: HashSet<u32>,
}

/// Whether `t`'s send into return `ret` is part of the graph: it is on, or
/// it has an automation envelope (which may raise it at any beat). A send
/// that is off and has none is no node, no delay and no input of the
/// return; raised or given an envelope, the graph is rebuilt with it.
pub fn send_wired(t: &Track, ret: u32) -> bool {
    t.send_db(ret) > -70.0 || t.envelope(crate::automation::Param::Send(ret)).is_some()
}

/// The sends the graph makes, as (track, return, pre-fader): each track's
/// wired sends into the returns after it in send order.
pub fn sends(tracks: &[Track]) -> Vec<(u32, u32, bool)> {
    let returns = ordered_returns(tracks);
    let mut out = Vec::new();
    for t in tracks {
        let own = returns.iter().position(|r| r.id == t.id);
        for r in returns.iter().skip(own.map_or(0, |i| i + 1)) {
            if send_wired(t, r.id) {
                out.push((t.id, r.id, r.pre));
            }
        }
    }
    out
}

/// Return tracks in topological send order (if return `a` sends to return `b`,
/// `a` precedes `b` unless a cycle forces track order to break it).
pub(crate) fn ordered_returns(tracks: &[Track]) -> Vec<&Track> {
    let rets: Vec<&Track> = tracks.iter().filter(|t| t.is_return()).collect();
    let n = rets.len();
    let mut indeg = vec![0usize; n];
    for (i, a) in rets.iter().enumerate() {
        for (j, b) in rets.iter().enumerate() {
            if i != j && a.send_db(b.id) > -70.0 {
                indeg[j] += 1;
            }
        }
    }
    let mut used = vec![false; n];
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let next = (0..n)
            .find(|&i| !used[i] && indeg[i] == 0)
            .unwrap_or_else(|| (0..n).find(|&i| !used[i]).unwrap());
        used[next] = true;
        out.push(rets[next]);
        for (j, b) in rets.iter().enumerate() {
            if !used[j] && rets[next].send_db(b.id) > -70.0 {
                indeg[j] -= 1;
            }
        }
    }
    out
}

impl<'a> Solo<'a> {
    pub fn of(tracks: &'a [Track]) -> Self {
        let mut implied = HashSet::new();
        let nodes = crate::session::groups::nodes(tracks);
        let mut below_solo = vec![false; tracks.len()];
        for (i, t) in tracks.iter().enumerate() {
            if let Some(p) = nodes[i].parent {
                below_solo[i] = below_solo[p] || tracks[p].solo;
                if below_solo[i] {
                    implied.insert(t.id);
                }
            }
            if t.solo && t.parked_plugin_input.is_none() {
                let mut at = nodes[i].parent;
                while let Some(p) = at {
                    implied.insert(tracks[p].id);
                    at = nodes[p].parent;
                }
            }
        }
        let mut downstream_returns = Vec::new();
        let rets = ordered_returns(tracks);
        // Seed from non-return tracks, then propagate through topologically ordered returns.
        for t in tracks.iter().filter(|t| !t.is_return()) {
            let solo = t.solo || implied.contains(&t.id);
            if t.parked_plugin_input.is_some() || !solo || t.mute {
                continue;
            }
            for r in &rets {
                if t.send_db(r.id) > -70.0 && !downstream_returns.contains(&r.id) {
                    downstream_returns.push(r.id);
                }
            }
        }
        for (i, r) in rets.iter().enumerate() {
            let active_solo =
                r.parked_plugin_input.is_none() && (r.solo || downstream_returns.contains(&r.id));
            if !active_solo || r.mute {
                continue;
            }
            for dst in &rets[i + 1..] {
                if r.send_db(dst.id) > -70.0 && !downstream_returns.contains(&dst.id) {
                    downstream_returns.push(dst.id);
                }
            }
        }
        Solo {
            all: tracks,
            tracks: tracks
                .iter()
                .any(|t| t.solo && !t.is_return() && t.parked_plugin_input.is_none()),
            returns: tracks.iter().any(|t| t.solo && t.is_return()),
            downstream_returns,
            implied,
        }
    }

    fn switches(&self, t: &Track) -> (bool, bool) {
        if t.parked_plugin_input.is_some() {
            return (true, false);
        }
        let source = t.plugin_input.and_then(|input| {
            self.all.iter().find(|s| {
                s.id == input.track && s.split_instrument().is_some_and(|i| i.uid == input.insert)
            })
        });
        (
            t.mute || source.is_some_and(|s| s.mute),
            t.solo || self.implied.contains(&t.id) || source.is_some_and(|s| s.solo),
        )
    }

    /// Whether `t`'s own output reaches Main.
    fn main(&self, t: &Track) -> bool {
        let (mute, solo) = self.switches(t);
        !mute
            && (solo
                || if t.is_return() {
                    !self.returns || self.downstream_returns.contains(&t.id)
                } else {
                    !(self.tracks || self.returns)
                })
    }

    /// Whether `t`'s sends feed the returns.
    fn sends(&self, t: &Track) -> bool {
        let (mute, solo) = self.switches(t);
        !mute
            && (solo
                || if t.is_return() {
                    !self.returns || self.downstream_returns.contains(&t.id)
                } else {
                    !self.tracks
                })
    }

    /// `t`'s fader gate: 1 if mute and solo let it reach Main.
    pub fn fader_gate(&self, t: &Track) -> f32 {
        if self.main(t) {
            1.0
        } else {
            0.0
        }
    }

    /// `t`'s send gate: 1 if mute and solo let its sends feed the returns.
    pub fn send_gate(&self, t: &Track) -> f32 {
        if self.sends(t) {
            1.0
        } else {
            0.0
        }
    }
}

/// The device channels of a track's input port (the first port if it
/// names none or one this device lacks).
pub fn input_channels(t: &Track, io: &IoSetup, device: usize) -> Vec<usize> {
    let port = t
        .input
        .as_deref()
        .and_then(|n| io.input(n))
        .or(io.inputs.first());
    port.map(|p| p.channels.iter().copied().filter(|c| *c < device).collect())
        .unwrap_or_default()
}

impl Build<'_> {
    /// Add `id`: a fresh processor if it is new, else keep the running one.
    fn put(
        &mut self,
        g: &mut GraphDesc,
        id: NodeId,
        ins: usize,
        outs: usize,
        make: impl FnOnce(&mut Self) -> Box<dyn Processor>,
    ) {
        if self.running.contains(&id) {
            g.keep(id, ins, outs);
        } else {
            let p = make(self);
            g.add_boxed(id, ins, outs, Some(p));
        }
    }

    /// `t`'s clips in samples (clips whose file is not loaded, or whose
    /// pitched render is not ready yet, are skipped: silent).
    fn regions(&self, t: &Track) -> Vec<Region> {
        let sr = self.sample_rate;
        let at = |s: f64| (s.max(0.0) * sr).round() as u64;
        t.clips
            .iter()
            .filter_map(|c| {
                let m = self.media.get(c.source().as_ref())?;
                Some(Region {
                    audio: m.audio.clone(),
                    start: at(c.start * 60.0 / self.tempo),
                    offset: at(c.offset),
                    len: at(c.length),
                    fade_in: at(c.fade_in),
                    fade_out: at(c.fade_out),
                    gain: crate::session::gain(c.gain_db),
                })
            })
            .collect()
    }

    /// Track `track`'s record tap for take `take`, `width` channels wide,
    /// if it is (or just became) part of the graph.
    fn record_tap(
        &mut self,
        g: &mut GraphDesc,
        track: u32,
        take: u32,
        width: usize,
    ) -> Option<NodeId> {
        let id = self.ids.id(Made::Tap { track, take });
        if self.running.contains(&id) {
            g.keep(id, width, width);
        } else {
            let rt = self
                .take
                .as_mut()
                .and_then(|(_, taps)| taps.remove(&track))?;
            g.add(id, width, width, rt);
        }
        g.set_live(id, true);
        Some(id)
    }

    /// A fresh lane for `(node, slot)`: the writer stays with the rig.
    fn lane(&mut self, node: NodeId, slot: u8) -> LaneReader {
        let (w, r) = Lane::new(MAX_POINTS);
        self.lanes.insert((node, slot), w);
        r
    }

    /// Record `from` at `point` when rendering.
    fn tap(&mut self, g: &mut GraphDesc, point: crate::export::Point, from: NodeId) {
        if let Some(t) = self.taps.as_deref_mut() {
            t.tap(g, point, from);
        }
    }

    fn meter(&mut self, g: &mut GraphDesc, id: NodeId, ch: usize) {
        self.put(g, id, ch, ch, |b| {
            let m = b
                .meters
                .entry(id)
                .or_insert_with(|| Arc::new(PeakMeter::new()))
                .clone();
            Box::new(MeterTap::new(m))
        });
    }

    #[cfg(test)]
    /// A bare main bus (no safety limiter), so tests see the graph's exact samples.
    pub fn graph(self) -> GraphDesc {
        self.graph_with_strip(
            crate::channel_strip::Master {
                limiter: false,
                ..Default::default()
            },
            None,
        )
    }
    fn strip(
        &mut self,
        g: &mut GraphDesc,
        target: crate::channel_strip::ChannelTarget,
        s: crate::channel_strip::Settings,
        from: NodeId,
    ) -> NodeId {
        if !s.active() {
            return from;
        }
        let id = strip_node(target);
        let mut live = self.strips.as_deref_mut();
        // The running strip stays and, in the live graph, takes the settings
        // through its control (an offline render plays what is running).
        let kept = self.running.contains(&id)
            && live
                .as_deref_mut()
                .is_none_or(|map| map.get_mut(&id).map(|c| c.set(s)).is_some());
        if kept {
            g.keep(id, 2, 2);
        } else {
            let (strip, control) = crate::channel_strip::Strip::new(s);
            if let Some(map) = live {
                map.insert(id, control);
            }
            g.add_boxed(id, 2, 2, Some(Box::new(strip)));
        }
        g.connect(from, id);
        id
    }
    fn pitch_tap(
        &mut self,
        g: &mut GraphDesc,
        target: crate::channel_strip::ChannelTarget,
        feed: &Arc<crate::channel_strip::PitchFeed>,
        from: NodeId,
        width: usize,
        channels: [usize; 2],
    ) {
        let id = self.ids.id(Made::PitchTap {
            target,
            feed: Arc::as_ptr(feed) as usize,
            width,
            channels,
        });
        self.put(g, id, width, 1, |_| {
            Box::new(crate::channel_strip::PitchTap::new(feed.clone(), channels))
        });
        g.connect(from, id).set_live(id, true);
    }
    fn wire_io_and_main(
        &mut self,
        g: &mut GraphDesc,
        master: crate::channel_strip::Master,
        main_tuner: Option<&Arc<crate::channel_strip::PitchFeed>>,
    ) -> (usize, usize, NodeId) {
        let n_in = self.input_channels.max(1);
        let n_out = self.output_channels.max(2);
        self.put(g, INPUT, n_in, n_in, |_| Box::new(Gain::new(1.0)));
        g.set_input(INPUT).set_live(INPUT, true);
        self.meter(g, INPUT_METER, n_in);
        g.connect(INPUT, INPUT_METER).set_live(INPUT_METER, true);
        self.put(g, OUTPUT, n_out, n_out, |_| Box::new(Gain::new(1.0)));
        g.set_output(OUTPUT);
        let main = gain(self.main_db);
        self.put(g, MAIN, 2, 2, |_| {
            Box::new(Fader::new(main, master.pan, 1.0, Law::Volume))
        });
        self.meter(g, MAIN_METER, 2);
        let main_out = self.io.main.clone();
        let mp = self.ids.id(Made::MainOut {
            channels: main_out.clone(),
        });
        self.put(g, mp, 2, n_out, |_| Box::new(Place::new(main_out)));
        let rendering = self.taps.is_some();
        // The safety limiter sits after the main fader, before the meter, the
        // device and the export tap, so all three see what it lets through.
        let limited = if master.limiter {
            let id = self.ids.id(Made::Limiter {
                ceiling_db: master.ceiling_db.to_bits(),
                rendering,
            });
            let ceiling = master.ceiling_db;
            self.put(g, id, 2, 2, |_| {
                Box::new(crate::channel_strip::MainLimiter::new(ceiling, !rendering))
            });
            g.connect(MAIN, id);
            id
        } else {
            MAIN
        };
        g.connect(limited, MAIN_METER)
            .connect(MAIN_METER, mp)
            .connect(mp, OUTPUT);
        self.tap(g, crate::export::Point::Main, MAIN_METER);
        let (on, per_bar, note) = self.metronome;
        self.put(g, METRONOME, 0, 2, |_| {
            Box::new(Metronome::new(on, per_bar, note))
        });
        let needs_mix = master.strip.active()
            || main_tuner.is_some()
            || self
                .taps
                .as_deref()
                .is_some_and(|taps| taps.wants(crate::export::Point::MainDry));
        let mix = needs_mix.then(main_mix);
        if let Some(mix) = mix {
            self.put(g, mix, 2, 2, |_| Box::new(Gain::new(1.0)));
            self.tap(g, crate::export::Point::MainDry, mix);
        }
        let main_input = if master.strip.active() || main_tuner.is_some() {
            let mix = mix.expect("master processing has an input mix node");
            let main = crate::channel_strip::ChannelTarget::Main;
            let processed = self.strip(g, main, master.strip, mix);
            g.connect(processed, MAIN);
            if let Some(feed) = main_tuner {
                self.pitch_tap(
                    g,
                    crate::channel_strip::ChannelTarget::Main,
                    feed,
                    mix,
                    2,
                    [0, 1],
                );
            }
            mix
        } else {
            if let Some(mix) = mix {
                g.connect(mix, MAIN);
                mix
            } else {
                MAIN
            }
        };
        if !rendering {
            g.connect(METRONOME, main_input);
        }
        if let Some(report) = self.scan.clone() {
            self.put(g, SCANNER, n_in, n_out, |_| Box::new(Scanner::new(report)));
            g.connect(INPUT, SCANNER)
                .connect(SCANNER, OUTPUT)
                .set_live(SCANNER, true);
        }
        if self.probing {
            let present = if self.running.contains(&PROBE) {
                g.keep(PROBE, n_in, n_out);
                true
            } else if let Some(p) = self.probe.take() {
                g.add(PROBE, n_in, n_out, p);
                true
            } else {
                false
            };
            if present {
                g.connect(INPUT, PROBE)
                    .connect(PROBE, OUTPUT)
                    .set_live(PROBE, true);
            }
        }
        (n_in, n_out, main_input)
    }

    fn wire_split_instruments(&mut self, g: &mut GraphDesc) -> HashSet<PluginInput> {
        let mut pairs = HashSet::new();
        for source in self.tracks {
            let Some(ins) = source.split_instrument() else {
                continue;
            };
            let id = plugin(ins.uid);
            let width = usize::from(ins.stereo_outputs) * 2;
            if let Some(p) = self.plugins.remove(&ins.uid) {
                g.add_boxed(id, 2, width, Some(p));
            } else if self.running.contains(&id) {
                g.keep(id, 2, width);
            } else {
                continue;
            }
            let active = !ins.bypass && source.frozen.is_none();
            if !active {
                g.park(id);
            }
            for bus in 0..ins.stereo_outputs {
                let input = PluginInput {
                    track: source.id,
                    insert: ins.uid,
                    bus,
                };
                let selector = pair_node(input);
                let left = usize::from(bus) * 2;
                self.put(g, selector, width, 2, |_| {
                    Box::new(Pick::new(vec![left, left + 1]))
                });
                if active {
                    g.connect(id, selector);
                }
                pairs.insert(input);
            }
        }
        pairs
    }

    fn wire_track_chain(
        &mut self,
        g: &mut GraphDesc,
        t: &Track,
        j: NodeId,
        frozen: bool,
    ) -> (NodeId, NodeId) {
        let mut last = j;
        let mut clean = j;
        for (index, ins) in t.inserts.iter().enumerate() {
            let id = plugin(ins.uid);
            let present = if let Some(p) = self.plugins.remove(&ins.uid) {
                g.add_boxed(id, 2, 2, Some(p));
                true
            } else if self.running.contains(&id) {
                g.keep(id, 2, 2);
                true
            } else {
                false
            };
            if present && (frozen || t.parked_plugin_input.is_some()) {
                g.park(id);
            } else if present && !ins.bypass && !self.skip.contains(&ins.uid) {
                g.connect(last, id);
                last = id;
                if index == 0 && t.kind == Kind::Midi {
                    clean = id;
                }
            }
        }
        (clean, last)
    }

    #[allow(clippy::too_many_arguments)]
    fn wire_track_inputs(
        &mut self,
        g: &mut GraphDesc,
        t: &Track,
        j: NodeId,
        f: NodeId,
        m: NodeId,
        n_in: usize,
        rendering: bool,
        take: Option<u32>,
        pairs: &HashSet<PluginInput>,
    ) {
        let listen = if t.plugin_input.is_some() {
            t.hears_plugin_input(self.take.is_some()) || (take.is_some() && t.print)
        } else {
            !rendering && (monitoring(t, self.playback) || (take.is_some() && t.print))
        };
        if let Some(input) = t.plugin_input {
            if pairs.contains(&input) {
                let mut from = pair_node(input);
                if let Some(n) = take.filter(|_| !t.print) {
                    if let Some(id) = self.record_tap(g, t.id, n, 2) {
                        g.connect(from, id);
                        from = id;
                    }
                }
                if listen {
                    g.connect(from, j);
                }
            }
        } else if listen || take.is_some() {
            let picked = input_channels(t, self.io, self.input_channels);
            let width = picked.len().max(1);
            let p = self.ids.id(Made::Pick {
                track: t.id,
                channels: picked.clone(),
            });
            self.put(g, p, n_in, width, |_| Box::new(Pick::new(picked)));
            g.connect(INPUT, p).set_live(p, true);
            let mut from = p;
            if let (Some(n), false) = (take, t.print) {
                if let Some(id) = self.record_tap(g, t.id, n, width) {
                    g.connect(p, id);
                    from = id;
                }
            }
            if listen {
                g.connect(from, j)
                    .set_live(j, true)
                    .set_live(f, true)
                    .set_live(m, true);
            }
        }
        if !t.clips.is_empty() && !listen {
            let regions = self.regions(t);
            let id = self.ids.id(Made::playlist(t.id, &regions));
            self.put(g, id, 0, 2, |_| Box::new(Playlist::new(regions)));
            g.connect(id, j);
        }
    }

    pub fn graph_with_strip(
        mut self,
        master: crate::channel_strip::Master,
        mut tuner: Option<(
            crate::channel_strip::ChannelTarget,
            Arc<crate::channel_strip::PitchFeed>,
        )>,
    ) -> GraphDesc {
        if self.taps.is_some() {
            tuner = None;
        }
        let mut g = GraphDesc::new();
        let rendering = self.taps.is_some();
        let main_tuner = tuner
            .as_ref()
            .filter(|(id, _)| *id == crate::channel_strip::ChannelTarget::Main)
            .map(|(_, f)| f);
        let (n_in, n_out, main_input) = self.wire_io_and_main(&mut g, master, main_tuner);
        let pairs = self.wire_split_instruments(&mut g);
        let solo = Solo::of(self.tracks);
        let sends = sends(self.tracks);
        // Each group's input: where its children's outputs sum.
        let mut heads: HashMap<u32, NodeId> = HashMap::new();
        for t in self.tracks {
            let (j, f, m) = (junction(t.id), fader(t.id), meter(t.id));
            let (level, pan, gate) = (gain(t.volume_db), t.pan, solo.fader_gate(t));
            // A group's children sum straight into the first node of its
            // chain (an insert, its strip or its fader), so a group costs
            // no copy beyond the sum. It keeps a junction only where its
            // summed input itself is listened to: a pre-fader send, the
            // tuner or a render of its chain.
            let summed = !t.is_group()
                || sends.iter().any(|s| s.0 == t.id && s.2)
                || tuner.as_ref().is_some_and(|(target, _)| {
                    *target == crate::channel_strip::ChannelTarget::Track(t.id)
                })
                || self
                    .taps
                    .as_deref()
                    .is_some_and(|taps| taps.wants(crate::export::Point::Chain(t.id)));
            if summed {
                self.put(&mut g, j, 2, 2, |_| Box::new(Gain::new(1.0)));
            }
            self.put(&mut g, f, 2, 2, |b| {
                Box::new(
                    Fader::new(level, pan, gate, Law::Volume)
                        .automated(Some(b.lane(f, 0)), Some(b.lane(f, 1))),
                )
            });
            self.meter(&mut g, m, 2);
            g.connect(f, m);
            self.tap(&mut g, crate::export::Point::Stem(t.id), m);
            if t.split_instrument().is_some() {
                continue;
            }
            let frozen = crate::export::frozen_region(t, self.media, self.sample_rate, self.tempo);
            match t.output.as_deref().and_then(|n| self.io.output(n)) {
                Some(port) => {
                    let ch = port.channels.clone();
                    let id = self.ids.id(Made::TrackOut {
                        track: t.id,
                        channels: ch.clone(),
                    });
                    self.put(&mut g, id, 2, n_out, |_| Box::new(Place::new(ch)));
                    g.connect(m, id).connect(id, OUTPUT);
                }
                None => {
                    let parent = t.group.and_then(|p| heads.get(&p));
                    g.connect(m, parent.copied().unwrap_or(main_input));
                }
            }
            let (mut clean, mut last) = self.wire_track_chain(&mut g, t, j, frozen.is_some());
            if t.parked_plugin_input.is_some() {
                continue;
            }
            let take = self
                .take
                .as_ref()
                .map(|(n, _)| *n)
                .filter(|_| t.arm && !t.is_return());
            if let (Some(n), true) = (take, t.print) {
                if let Some(id) = self.record_tap(&mut g, t.id, n, 2) {
                    g.connect(last, id);
                    last = id;
                }
            }
            if let Some(r) = frozen.clone() {
                let id = self.ids.id(Made::playlist(t.id, &r));
                self.put(&mut g, id, 0, 2, |_| Box::new(Playlist::new(r)));
                last = id;
                clean = id;
            }
            self.tap(&mut g, crate::export::Point::Chain(t.id), last);
            if let Some((_, feed)) = tuner
                .as_ref()
                .filter(|(target, _)| *target == crate::channel_strip::ChannelTarget::Track(t.id))
            {
                if t.tunes_device_input() {
                    let ports = input_channels(t, self.io, self.input_channels);
                    if let Some(&left) = ports.first() {
                        let right = ports.get(1).copied().unwrap_or(left);
                        self.pitch_tap(
                            &mut g,
                            crate::channel_strip::ChannelTarget::Track(t.id),
                            feed,
                            INPUT,
                            n_in,
                            [left, right],
                        );
                    }
                } else {
                    self.pitch_tap(
                        &mut g,
                        crate::channel_strip::ChannelTarget::Track(t.id),
                        feed,
                        clean,
                        2,
                        [0, 1],
                    );
                }
            }
            let target = crate::channel_strip::ChannelTarget::Track(t.id);
            last = self.strip(&mut g, target, t.strip, last);
            let insert = t.insert.as_ref().and_then(|i| {
                Some((
                    self.io.output(&i.send)?.channels.clone(),
                    self.io.input(&i.ret)?.channels.clone(),
                    i.latency,
                ))
            });
            match insert {
                Some((send_ch, ret_ch, latency)) => {
                    let latency = if latency > 0 {
                        latency
                    } else {
                        self.round_trip
                    };
                    let out = self.ids.id(Made::InsertSend {
                        track: t.id,
                        channels: send_ch.clone(),
                    });
                    self.put(&mut g, out, 2, n_out, |_| Box::new(Place::new(send_ch)));
                    let back = self.ids.id(Made::InsertReturn {
                        track: t.id,
                        channels: ret_ch.clone(),
                        latency,
                    });
                    let width = ret_ch.len().max(1);
                    self.put(&mut g, back, n_in, width, |_| {
                        Box::new(Pick::returning(ret_ch, latency))
                    });
                    g.connect(last, out)
                        .connect(out, OUTPUT)
                        .connect(INPUT, back)
                        .connect(back, f)
                        .set_live(back, true);
                }
                None => {
                    g.connect(last, f);
                }
            }
            if t.is_group() {
                // Without a junction, the one edge out of it names the head.
                let head = match g.edges.iter().position(|e| e.from == j && !summed) {
                    Some(at) => g.edges.remove(at).to,
                    None => j,
                };
                heads.insert(t.id, head);
            }
            // A send that joins a track already playing comes up from
            // silence over the fader's glide, as a send turned up does.
            let joins = self.running.contains(&f);
            for &(_, ret, pre) in sends.iter().filter(|s| s.0 == t.id) {
                let id = self.ids.id(Made::Send { track: t.id, ret });
                let (amount, gate) = (gain(t.send_db(ret)), solo.send_gate(t));
                self.put(&mut g, id, 2, 2, |b| {
                    let send = Fader::new(amount, 0.0, gate, Law::Send)
                        .automated(Some(b.lane(id, 0)), None);
                    Box::new(if joins { send.from_silence() } else { send })
                });
                g.connect(if pre { last } else { f }, id)
                    .connect(id, junction(ret));
            }
            if t.is_return() || t.is_group() || t.kind == Kind::Midi || frozen.is_some() {
                continue;
            }
            self.wire_track_inputs(&mut g, t, j, f, m, n_in, rendering, take, &pairs);
        }
        if let Some(t) = self.taps.as_deref() {
            let sinks: Vec<NodeId> = t.made.iter().map(|t| t.node).collect();
            if !sinks.is_empty() {
                g.park_unheard(&sinks);
            }
        }
        g
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u32, kind: Kind, solo: bool) -> Track {
        let mut t = Track::new(id, kind, String::new());
        t.solo = solo;
        t
    }

    #[test]
    fn solo_in_place_keeps_the_soloed_tracks_sends() {
        let tracks = vec![
            track(1, Kind::Audio, true),
            track(2, Kind::Audio, false),
            track(3, Kind::Return, false),
        ];
        let s = Solo::of(&tracks);
        assert_eq!(
            (s.fader_gate(&tracks[0]), s.send_gate(&tracks[0])),
            (1.0, 1.0)
        );
        assert_eq!(
            (s.fader_gate(&tracks[1]), s.send_gate(&tracks[1])),
            (0.0, 0.0)
        );
        assert_eq!(
            s.fader_gate(&tracks[2]),
            1.0,
            "returns stay audible when a track is soloed"
        );
    }

    #[test]
    fn soloing_a_return_keeps_every_send_feeding_it() {
        let tracks = vec![
            track(1, Kind::Audio, false),
            track(2, Kind::Return, true),
            track(3, Kind::Return, false),
        ];
        let s = Solo::of(&tracks);
        assert_eq!(
            (s.fader_gate(&tracks[0]), s.send_gate(&tracks[0])),
            (0.0, 1.0)
        );
        assert_eq!(s.fader_gate(&tracks[1]), 1.0);
        assert_eq!(s.fader_gate(&tracks[2]), 0.0);
    }

    #[test]
    fn soloing_a_track_or_sub_bus_keeps_downstream_return_chain_open() {
        let mut src = track(1, Kind::Audio, true);
        src.sends.insert(10, 0.0);
        let mut other = track(2, Kind::Audio, false);
        other.sends.insert(10, 0.0);
        let mut sub_bus = track(10, Kind::Return, false);
        sub_bus.sends.insert(20, 0.0);
        let two_bus = track(20, Kind::Return, false);
        let unrelated = track(30, Kind::Return, false);

        // Soloing a track keeps sub_bus -> two_bus sends open while gating other tracks.
        let tracks = vec![
            src.clone(),
            other.clone(),
            sub_bus.clone(),
            two_bus.clone(),
            unrelated.clone(),
        ];
        let s = Solo::of(&tracks);
        assert_eq!(
            (s.fader_gate(&tracks[0]), s.send_gate(&tracks[0])),
            (1.0, 1.0)
        );
        assert_eq!(
            (s.fader_gate(&tracks[1]), s.send_gate(&tracks[1])),
            (0.0, 0.0)
        );
        assert_eq!(
            (s.fader_gate(&tracks[2]), s.send_gate(&tracks[2])),
            (1.0, 1.0)
        );
        assert_eq!(s.fader_gate(&tracks[3]), 1.0);

        // Soloing sub_bus keeps downstream two_bus open while gating unrelated returns.
        src.solo = false;
        sub_bus.solo = true;
        let tracks = vec![
            src.clone(),
            other.clone(),
            sub_bus.clone(),
            two_bus.clone(),
            unrelated.clone(),
        ];
        let s = Solo::of(&tracks);
        assert_eq!(
            (s.fader_gate(&tracks[0]), s.send_gate(&tracks[0])),
            (0.0, 1.0)
        );
        assert_eq!(
            (s.fader_gate(&tracks[2]), s.send_gate(&tracks[2])),
            (1.0, 1.0)
        );
        assert_eq!(
            (s.fader_gate(&tracks[3]), s.send_gate(&tracks[3])),
            (1.0, 1.0)
        );
        assert_eq!(
            (s.fader_gate(&tracks[4]), s.send_gate(&tracks[4])),
            (0.0, 0.0)
        );

        // Out-of-order return tracks (two_bus before sub_bus) still resolve topologically.
        let ooo_rets = [two_bus.clone(), sub_bus.clone()];
        let ordered = ordered_returns(&ooo_rets);
        assert_eq!(
            ordered.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![10, 20]
        );
        let ooo_tracks = [src, two_bus, sub_bus, unrelated];
        let s_ooo = Solo::of(&ooo_tracks);
        assert_eq!(s_ooo.fader_gate(&ooo_tracks[1]), 1.0);
    }
}

#[cfg(test)]
#[path = "metronome_playback_test.rs"]
mod metronome_playback_test;

#[cfg(test)]
#[path = "graph_groups_test.rs"]
mod graph_groups_test;
