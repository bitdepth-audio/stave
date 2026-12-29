//! Group tracks in the graph: a group's children sum straight into the
//! first node of its chain (no junction, so no copy beyond the sum), mute
//! and solo follow Ableton, latency lines up across groups, and a
//! 160-track session in 12 groups compiles and runs.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use bitdepth_engine::automation::LaneWriter;
use bitdepth_engine::{
    CompileReport, Engine, EngineConfig, Gain, GraphDesc, ProcessContext, Processor,
    TransportCommand,
};

use super::*;
use crate::prefs::Port;
use crate::session::Insert;

const BLOCK: usize = 64;
const RATE: f64 = 48_000.0;

/// A unit impulse on both channels `lat` frames after the transport
/// starts, with `lat` latency reported: an instrument late by its latency.
struct Click {
    lat: u32,
    at: u64,
}

impl Processor for Click {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn latency(&self) -> u32 {
        self.lat
    }
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            let v = if self.at + i as u64 == u64::from(self.lat) {
                1.0
            } else {
                0.0
            };
            for o in cx.outputs.iter_mut() {
                o[i] = v;
            }
        }
        self.at += cx.frames as u64;
    }
}

/// A plain delay of `lat` frames that says so.
struct Late {
    lat: usize,
    line: Vec<[f32; 2]>,
    at: usize,
}

impl Late {
    fn new(lat: usize) -> Self {
        Self {
            lat,
            line: vec![[0.0; 2]; lat],
            at: 0,
        }
    }
}

impl Processor for Late {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn latency(&self) -> u32 {
        self.lat as u32
    }
    fn tail(&self) -> Option<u32> {
        Some(self.lat as u32)
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            let input = [cx.inputs[0][i], cx.inputs[1][i]];
            let out = self.line[self.at];
            self.line[self.at] = input;
            self.at = (self.at + 1) % self.lat;
            cx.outputs[0][i] = out[0];
            cx.outputs[1][i] = out[1];
        }
    }
}

fn insert(uid: u32) -> Insert {
    serde_json::from_value(serde_json::json!({"uid": uid, "plugin": "x", "name": "x"})).unwrap()
}

fn track(id: u32, kind: Kind, group: Option<u32>) -> Track {
    let mut t = Track::new(id, kind, format!("t{id}"));
    t.group = group;
    if kind == Kind::Audio {
        t.input = Some("A".into());
        t.monitor = Monitor::In;
    }
    t
}

/// The session's graph (no limiter), with its lanes kept quiet.
fn build(
    tracks: &[Track],
    mut plugins: HashMap<u32, Box<dyn Processor>>,
) -> (GraphDesc, HashMap<(NodeId, u8), LaneWriter>) {
    let io = IoSetup {
        inputs: vec![Port {
            name: "A".into(),
            channels: vec![0],
        }],
        outputs: vec![],
        main: vec![0, 1],
    };
    let media = crate::media::Library::default();
    let (mut ids, mut meters, mut lanes) = (Ids::default(), HashMap::new(), HashMap::new());
    let g = Build {
        skip: &HashSet::new(),
        tracks,
        main_db: 0.0,
        input_channels: 1,
        output_channels: 2,
        io: &io,
        round_trip: 0,
        scan: None,
        probing: false,
        probe: None,
        plugins: &mut plugins,
        sample_rate: RATE,
        metronome: (false, 4, 4),
        media: &media,
        tempo: 120.0,
        take: None,
        playback: false,
        running: &HashSet::new(),
        ids: &mut ids,
        meters: &mut meters,
        lanes: &mut lanes,
        strips: None,
        taps: None,
    }
    .graph();
    for w in lanes.values_mut() {
        w.set_active(false);
    }
    (g, lanes)
}

fn into(g: &GraphDesc, to: NodeId) -> HashSet<NodeId> {
    g.edges
        .iter()
        .filter(|e| e.to == to)
        .map(|e| e.from)
        .collect()
}

fn has(g: &GraphDesc, id: NodeId) -> bool {
    g.nodes.iter().any(|n| n.id == id)
}

/// Run `blocks` blocks of a sine on input 0; the left output, the
/// compile report and the fastest of three runs' time per block.
fn play(
    tracks: &[Track],
    plugins: impl Fn() -> HashMap<u32, Box<dyn Processor>>,
    blocks: usize,
) -> (Vec<f32>, CompileReport, f64) {
    let mut best = f64::MAX;
    let mut result = None;
    for _ in 0..3 {
        let (g, _lanes) = build(tracks, plugins());
        let (mut handle, mut engine) = Engine::new(EngineConfig::new(RATE, BLOCK));
        let report = handle.submit(g).unwrap();
        handle.transport(TransportCommand::Play);
        let mut input = vec![0.0f32; BLOCK];
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let mut out = Vec::with_capacity(blocks * BLOCK);
        let started = Instant::now();
        for b in 0..blocks {
            for (i, x) in input.iter_mut().enumerate() {
                *x = ((b * BLOCK + i) as f32 * 0.031).sin() * 0.25;
            }
            engine.process(&[&input], &mut [&mut l, &mut r], BLOCK);
            out.extend_from_slice(&l);
        }
        best = best.min(started.elapsed().as_secs_f64() / blocks as f64);
        result = Some((out, report));
    }
    let (out, report) = result.unwrap();
    (out, report, best)
}

#[test]
fn a_groups_children_sum_straight_into_its_chain_with_no_junction() {
    let mut tracks = vec![
        track(9, Kind::Group, None),
        track(1, Kind::Audio, Some(9)),
        track(2, Kind::Audio, Some(9)),
        track(3, Kind::Audio, None),
    ];
    let (g, _) = build(&tracks, HashMap::new());
    assert!(!has(&g, junction(9)), "no junction node for the group");
    assert_eq!(into(&g, fader(9)), HashSet::from([meter(1), meter(2)]));
    assert_eq!(
        into(&g, MAIN),
        HashSet::from([meter(9), meter(3), METRONOME])
    );
    // With a plugin on the group, the children feed the plugin.
    tracks[0].inserts.push(insert(50));
    let plugins = || HashMap::from([(50, Box::new(Gain::new(1.0)) as Box<dyn Processor>)]);
    let (g, _) = build(&tracks, plugins());
    assert!(!has(&g, junction(9)));
    assert_eq!(into(&g, plugin(50)), HashSet::from([meter(1), meter(2)]));
    assert_eq!(into(&g, fader(9)), HashSet::from([plugin(50)]));
    // A pre-fader send listens to the summed input: then it has a junction.
    tracks.push(track(20, Kind::Return, None));
    let mut pre = tracks.clone();
    pre[4].pre = true;
    pre[0].sends.insert(20, -6.0);
    let (g, _) = build(&pre, plugins());
    assert!(has(&g, junction(9)));
    assert_eq!(into(&g, junction(9)), HashSet::from([meter(1), meter(2)]));
    // A child with its own output port plays there, not into the group.
    let mut port = tracks.clone();
    port[1].output = Some("Nowhere".into());
    let (g, _) = build(&port, plugins());
    assert!(
        into(&g, plugin(50)).contains(&meter(1)),
        "an unknown port falls back to the group"
    );
}

#[test]
fn grouping_at_unity_changes_no_bit_of_the_mix_or_its_cost_in_buffers() {
    let flat = vec![track(1, Kind::Audio, None), track(2, Kind::Audio, None)];
    let mut grouped = flat.clone();
    grouped.insert(0, track(9, Kind::Group, None));
    grouped[1].group = Some(9);
    grouped[2].group = Some(9);
    grouped[2].pan = 0.5;
    let mut flat = flat;
    flat[1].pan = 0.5;
    let (a, ra, _) = play(&flat, HashMap::new, 200);
    let (b, rb, _) = play(&grouped, HashMap::new, 200);
    assert!(a.iter().any(|x| x.abs() > 0.1), "heard");
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
    assert_eq!(
        rb.nodes,
        ra.nodes + 2,
        "a group adds its fader and meter, nothing else"
    );
    assert_eq!(rb.delays, 0);
}

#[test]
fn a_groups_mute_and_solo_gate_as_in_ableton() {
    let mut tracks = vec![
        track(9, Kind::Group, None),
        track(1, Kind::Audio, Some(9)),
        track(8, Kind::Group, Some(9)),
        track(2, Kind::Audio, Some(8)),
        track(3, Kind::Audio, Some(9)),
        track(4, Kind::Audio, None),
        track(20, Kind::Return, None),
    ];
    tracks[3].sends.insert(20, 0.0);
    let gates = |tracks: &[Track]| {
        let s = Solo::of(tracks);
        tracks.iter().map(|t| s.fader_gate(t)).collect::<Vec<_>>()
    };
    assert_eq!(gates(&tracks), [1.0; 7]);
    // Soloing the group solos everything in it.
    tracks[0].solo = true;
    assert_eq!(gates(&tracks), [1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 1.0]);
    tracks[0].solo = false;
    // Soloing a track deep inside keeps the groups it plays through.
    tracks[3].solo = true;
    assert_eq!(gates(&tracks), [1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0]);
    let s = Solo::of(&tracks);
    assert_eq!(
        s.send_gate(&tracks[3]),
        1.0,
        "its send into the return stays"
    );
    assert_eq!(s.send_gate(&tracks[1]), 0.0);
    tracks[3].solo = false;
    // Muting the group silences what passes through it (its fader).
    tracks[0].mute = true;
    assert_eq!(gates(&tracks), [0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
    assert!(!crate::session::groups::audible(&tracks)[3]);
}

#[test]
fn latency_lines_up_inside_and_across_groups() {
    // Two instruments in a group (96 and 0 frames late) and a 32-frame
    // delay on the group; a third, outside, on time.
    let mut tracks = vec![
        track(9, Kind::Group, None),
        track(1, Kind::Midi, Some(9)),
        track(2, Kind::Midi, Some(9)),
        track(3, Kind::Midi, None),
    ];
    tracks[0].inserts.push(insert(60));
    for (i, uid) in [(1, 11), (2, 12), (3, 13)] {
        tracks[i].inserts.push(insert(uid));
    }
    let plugins = || {
        HashMap::from([
            (11, Box::new(Click { lat: 96, at: 0 }) as Box<dyn Processor>),
            (12, Box::new(Click { lat: 0, at: 0 }) as Box<dyn Processor>),
            (13, Box::new(Click { lat: 0, at: 0 }) as Box<dyn Processor>),
            (60, Box::new(Late::new(32)) as Box<dyn Processor>),
        ])
    };
    let (out, report, _) = play(&tracks, plugins, 8);
    let heard: Vec<(usize, f32)> = out
        .iter()
        .enumerate()
        .filter(|(_, x)| **x != 0.0)
        .map(|(i, x)| (i, *x))
        .collect();
    assert_eq!(heard, [(128, 3.0)], "all three clicks land together");
    assert_eq!(report.output_latency, 128);
}

/// 160 tracks in 12 groups (two nested), half of them instruments of
/// assorted latency, every track sending to a return.
fn big_session(grouped: bool) -> (Vec<Track>, Vec<(u32, u32)>) {
    let mut tracks = Vec::new();
    let mut clicks = Vec::new();
    let mut next = 1000;
    for g in 0..12u32 {
        let gid = 500 + g;
        let parent = match g {
            10 => Some(500),
            11 => Some(501),
            _ => None,
        };
        if grouped {
            tracks.push(track(gid, Kind::Group, parent));
        }
        let n = if g < 4 { 14 } else { 13 };
        for k in 0..n {
            let kind = if k % 2 == 0 { Kind::Audio } else { Kind::Midi };
            let mut t = track(next, kind, grouped.then_some(gid));
            t.sends.insert(900, -12.0);
            if kind == Kind::Midi {
                let uid = next + 10_000;
                t.inserts.push(insert(uid));
                clicks.push((uid, (next % 7) * 16));
            }
            tracks.push(t);
            next += 1;
        }
    }
    if grouped {
        // Nested groups follow their parents' children directly.
        let move_after = |tracks: &mut Vec<Track>, gid: u32, parent: u32| {
            let from = crate::session::groups::subtree(tracks, gid).unwrap();
            let run: Vec<Track> = tracks.drain(from).collect();
            let at = crate::session::groups::subtree(tracks, parent).unwrap().end;
            tracks.splice(at..at, run);
        };
        move_after(&mut tracks, 510, 500);
        move_after(&mut tracks, 511, 501);
    }
    tracks.push(track(900, Kind::Return, None));
    (tracks, clicks)
}

#[test]
fn a_160_track_session_in_12_groups_compiles_runs_and_costs_no_junction_copies() {
    let (flat, clicks) = big_session(false);
    let (grouped, _) = big_session(true);
    assert_eq!(flat.len(), 161);
    assert_eq!(grouped.len(), 173);
    crate::session::groups::check(&grouped).unwrap();
    let plugins = || {
        clicks
            .iter()
            .map(|&(uid, lat)| (uid, Box::new(Click { lat, at: 0 }) as Box<dyn Processor>))
            .collect::<HashMap<_, _>>()
    };
    let (g, _) = build(&grouped, plugins());
    for t in grouped.iter().filter(|t| t.is_group()) {
        assert!(!has(&g, junction(t.id)), "group {} has no junction", t.id);
        let kids: HashSet<NodeId> = grouped
            .iter()
            .filter(|c| c.group == Some(t.id))
            .map(|c| meter(c.id))
            .collect();
        assert_eq!(
            into(&g, fader(t.id)),
            kids,
            "group {} sums its children only",
            t.id
        );
    }
    let top: HashSet<NodeId> = grouped
        .iter()
        .filter(|t| t.group.is_none())
        .map(|t| meter(t.id))
        .chain([METRONOME])
        .collect();
    assert_eq!(into(&g, MAIN), top);
    let blocks = 400;
    let (a, ra, flat_block) = play(&flat, plugins, blocks);
    let (b, rb, group_block) = play(&grouped, plugins, blocks);
    assert_eq!(
        rb.nodes,
        ra.nodes + 12 * 2,
        "each group is a fader and a meter"
    );
    assert!(b.iter().all(|x| x.is_finite()) && b.iter().any(|x| x.abs() > 0.01));
    assert!(a.iter().any(|x| x.abs() > 0.01));
    let budget = BLOCK as f64 / RATE;
    eprintln!(
        "160 tracks: {:.1} µs/block flat, {:.1} grouped (12 groups), budget {:.1}; buffers {} → {}",
        flat_block * 1e6,
        group_block * 1e6,
        budget * 1e6,
        ra.buffers,
        rb.buffers
    );
    assert!(
        group_block <= flat_block * 1.5 + 20e-6,
        "12 groups cost {group_block:e} s/block against {flat_block:e} without"
    );
    if !cfg!(debug_assertions) {
        assert!(
            group_block < budget,
            "{group_block:e} s/block, budget {budget:e}"
        );
    }
}

#[test]
fn stems_and_renders_tap_a_group_like_any_track() {
    let tracks = vec![
        track(9, Kind::Group, None),
        track(1, Kind::Audio, Some(9)),
        track(2, Kind::Audio, None),
    ];
    let io = IoSetup {
        inputs: vec![Port {
            name: "A".into(),
            channels: vec![0],
        }],
        outputs: vec![],
        main: vec![0, 1],
    };
    let media = crate::media::Library::default();
    let (mut ids, mut meters, mut lanes) = (Ids::default(), HashMap::new(), HashMap::new());
    use crate::export::{Point, Taps};
    let mut taps = Taps::new(vec![
        Point::Main,
        Point::MainDry,
        Point::Stem(9),
        Point::Stem(1),
        Point::Chain(9),
    ]);
    let g = Build {
        skip: &HashSet::new(),
        tracks: &tracks,
        main_db: 0.0,
        input_channels: 1,
        output_channels: 2,
        io: &io,
        round_trip: 0,
        scan: None,
        probing: false,
        probe: None,
        plugins: &mut HashMap::new(),
        sample_rate: RATE,
        metronome: (false, 4, 4),
        media: &media,
        tempo: 120.0,
        take: None,
        playback: false,
        running: &HashSet::new(),
        ids: &mut ids,
        meters: &mut meters,
        lanes: &mut lanes,
        strips: None,
        taps: Some(&mut taps),
    }
    .graph();
    let made: Vec<Point> = taps.made.iter().map(|t| t.point).collect();
    assert_eq!(
        made,
        [
            Point::Main,
            Point::MainDry,
            Point::Stem(9),
            Point::Chain(9),
            Point::Stem(1)
        ]
    );
    let dry = taps
        .made
        .iter()
        .find(|t| t.point == Point::MainDry)
        .unwrap();
    assert_eq!(into(&g, dry.node), HashSet::from([main_mix()]));
    // Rendering the group's chain needs its summed input: it keeps a junction.
    assert!(has(&g, junction(9)));
    let chain = taps
        .made
        .iter()
        .find(|t| t.point == Point::Chain(9))
        .unwrap()
        .node;
    assert_eq!(into(&g, chain), HashSet::from([junction(9)]));
}
