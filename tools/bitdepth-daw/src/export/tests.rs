//! Offline renders of small sessions through the real graph builder and
//! engine (no device): exact samples, delay compensation, MIDI timing
//! and frozen playback.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use bitdepth_engine::{
    Engine, EngineConfig, EventKind, ProcessContext, Processor, TransportCommand,
};
use stave_measure::loudness::{LevelMeasure, TruePeak};

use super::render::{run, Plan};
use super::{Job, Point, Taps};
use crate::graph::Build;
use crate::media::{Library, Media};
use crate::prefs::IoSetup;
use crate::processors::{Sequenced, Timed};
use crate::session::{gain, Clip, Insert, Kind, Track};

pub(super) const SR: f64 = 48_000.0;
/// At 120 BPM a beat is 24 000 frames.
pub(super) const TEMPO: f64 = 120.0;

/// Delays its input by `latency` frames and reports it.
struct Latent {
    line: Vec<[f32; 2]>,
    at: usize,
    calls: Arc<AtomicU32>,
}

impl Latent {
    fn new(latency: usize) -> (Latent, Arc<AtomicU32>) {
        let calls = Arc::new(AtomicU32::new(0));
        (
            Latent {
                line: vec![[0.0; 2]; latency],
                at: 0,
                calls: calls.clone(),
            },
            calls,
        )
    }
}

impl Processor for Latent {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn latency(&self) -> u32 {
        self.line.len() as u32
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        for i in 0..cx.frames {
            let input = [cx.inputs[0][i], cx.inputs[1 % cx.inputs.len()][i]];
            let out = std::mem::replace(&mut self.line[self.at], input);
            self.at = (self.at + 1) % self.line.len();
            for (c, o) in cx.outputs.iter_mut().enumerate().take(2) {
                o[i] = out[c];
            }
        }
    }
}

/// A test instrument: a full-scale click on the frame of every note-on.
struct Clicker;

impl Processor for Clicker {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for o in cx.outputs.iter_mut() {
            o[..cx.frames].fill(0.0);
        }
        for e in cx.events {
            if let EventKind::NoteOn { .. } = e.kind {
                for o in cx.outputs.iter_mut() {
                    o[e.frame as usize] = 1.0;
                }
            }
        }
    }
}

fn media(data: Vec<f32>) -> Arc<Media> {
    let seconds = data.len() as f64 / SR;
    Arc::new(Media {
        audio: crate::media::Audio::resident(vec![data]),
        spans: None,
        peaks: Default::default(),
        rate: SR as u32,
        seconds,
    })
}

/// An audio track playing file `file` (`frames` long) from beat `start`.
fn audio(id: u32, file: &str, frames: usize, start: f64) -> Track {
    let mut t = Track::new(id, Kind::Audio, format!("T{id}"));
    t.clips = vec![Clip {
        id,
        name: String::new(),
        file: file.into(),
        start,
        offset: 0.0,
        length: frames as f64 / SR,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        notes: Default::default(),
        expression: Vec::new(),
        transpose: 0,
        detune: 0,
    }]
    .into();
    t
}

pub(super) fn insert(uid: u32) -> Insert {
    Insert {
        uid,
        stereo_outputs: 1,
        plugin: String::new(),
        name: String::new(),
        vendor: String::new(),
        bypass: false,
        state: Default::default(),
        values: Default::default(),
        automation: Default::default(),
        mpe_bend: crate::session::MPE_BEND,
    }
}

/// An impulse `len` frames long at frame `at`.
fn impulse(len: usize, at: usize) -> Vec<f32> {
    let mut v = vec![0.0; len];
    v[at] = 1.0;
    v
}

/// Render `points` of `tracks` from frame 0 per `plan`, at block size 128.
fn render(
    tracks: &[Track],
    media: &Library,
    plugins: HashMap<u32, Box<dyn Processor>>,
    points: Vec<Point>,
    plan: Plan,
) -> Vec<[Vec<f32>; 2]> {
    render_main(
        tracks,
        media,
        plugins,
        points,
        (plan, 128),
        crate::channel_strip::Master {
            limiter: false,
            ..Default::default()
        },
    )
}

/// [`render`] with the main bus set up as `master`, on an engine whose
/// blocks are at most `engine_block`.
pub(super) fn render_main(
    tracks: &[Track],
    media: &Library,
    plugins: HashMap<u32, Box<dyn Processor>>,
    points: Vec<Point>,
    (plan, engine_block): (Plan, usize),
    master: crate::channel_strip::Master,
) -> Vec<[Vec<f32>; 2]> {
    let mut r = Rendering::new(tracks, media, plugins, points, engine_block, master);
    r.render(plan)
}

/// A session's graph on an engine of its own, rendered as often as asked.
struct Rendering {
    h: bitdepth_engine::EngineHandle,
    engine: bitdepth_engine::AudioEngine,
    taps: Taps,
    latency: Vec<u32>,
}

impl Rendering {
    fn new(
        tracks: &[Track],
        media: &Library,
        mut plugins: HashMap<u32, Box<dyn Processor>>,
        points: Vec<Point>,
        engine_block: usize,
        master: crate::channel_strip::Master,
    ) -> Self {
        let (mut h, engine) = Engine::new(EngineConfig::new(SR, engine_block));
        let io = IoSetup {
            inputs: Vec::new(),
            outputs: Vec::new(),
            main: vec![0, 1],
        };
        let mut taps = Taps::new(points);
        let (running, mut meters, mut lanes) = (HashSet::new(), HashMap::new(), HashMap::new());
        let desc = Build {
            skip: &std::collections::HashSet::new(),
            tracks,
            main_db: 0.0,
            input_channels: 0,
            output_channels: 2,
            io: &io,
            round_trip: 0,
            scan: None,
            probing: false,
            probe: None,
            plugins: &mut plugins,
            sample_rate: SR,
            metronome: (true, 4, 4),
            media,
            tempo: TEMPO,
            take: None,
            playback: false,
            running: &running,
            ids: &mut Default::default(),
            meters: &mut meters,
            lanes: &mut lanes,
            strips: None,
            taps: Some(&mut taps),
        }
        .graph_with_strip(master, None);
        h.submit(desc).unwrap();
        let latency: Vec<u32> = taps
            .made
            .iter()
            .map(|t| h.layout().arrival(t.node).unwrap())
            .collect();
        Self {
            h,
            engine,
            taps,
            latency,
        }
    }

    /// Render `plan` from frame 0, as an export does.
    fn render(&mut self, plan: Plan) -> Vec<[Vec<f32>; 2]> {
        // Each render records from its own start.
        for t in &self.taps.made {
            *t.rec.lock().unwrap() = super::spool::Spool::new();
        }
        for c in [
            TransportCommand::Loop(None),
            TransportCommand::Locate(0),
            TransportCommand::Play,
        ] {
            self.h.transport(c);
        }
        let takes = run(
            &mut self.engine,
            &self.taps.made,
            &self.latency,
            plan,
            &Job::new(crate::export::RenderKind::Test),
        )
        .unwrap();
        takes.iter().map(crate::export::Take::load).collect()
    }
}

#[test]
fn a_tone_through_a_fader_at_minus_6_renders_exactly() {
    let tone: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.05).sin() * 0.8).collect();
    let mut lib = Library::new();
    lib.insert("tone.wav".into(), media(tone.clone()));
    let mut t = audio(1, "tone.wav", 1000, 0.0);
    t.volume_db = -6.0;
    let out = render(
        &[t],
        &lib,
        HashMap::new(),
        vec![Point::Main],
        Plan {
            frames: 2000,
            tail: 0,
            block: 4096,
        },
    );
    let g = gain(-6.0);
    assert_eq!(
        out[0][0].len(),
        2000,
        "the range, exactly (no tail asked for)"
    );
    for side in &out[0] {
        for (i, &x) in side.iter().enumerate() {
            let want = tone.get(i).map_or(0.0, |s| s * g);
            assert_eq!(x, want, "frame {i}");
        }
    }
}

#[test]
fn top_level_stems_null_against_main_with_a_group_and_a_return() {
    let mut lib = Library::new();
    lib.insert("child.wav".into(), media(vec![0.25; 1000]));
    lib.insert("lead.wav".into(), media(vec![0.125; 1000]));
    let mut group = Track::new(9, Kind::Group, "Group".into());
    group.volume_db = -3.0;
    let mut child = audio(1, "child.wav", 1000, 0.0);
    child.group = Some(9);
    let mut lead = audio(2, "lead.wav", 1000, 0.0);
    lead.sends.insert(3, -6.0);
    let ret = Track::new(3, Kind::Return, "Return".into());
    // A master limiter driven hard: Main is squashed, MainDry is not.
    let out = render_main(
        &[group, child, lead, ret],
        &lib,
        HashMap::new(),
        vec![
            Point::Main,
            Point::MainDry,
            Point::Stem(9),
            Point::Stem(1),
            Point::Stem(2),
            Point::Stem(3),
        ],
        (
            Plan {
                frames: 1000,
                tail: 0,
                block: 4096,
            },
            128,
        ),
        crate::channel_strip::Master {
            limiter: true,
            ceiling_db: -12.0,
            ..Default::default()
        },
    );
    let peak = |side: &[f32]| side.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(
        peak(&out[0][0]) < 0.8 * peak(&out[1][0]),
        "the limiter works on Main ({} vs MainDry {})",
        peak(&out[0][0]),
        peak(&out[1][0])
    );
    let sum = (0..1000)
        .map(|i| out[2][0][i] + out[4][0][i] + out[5][0][i])
        .collect::<Vec<_>>();
    let peak = sum
        .iter()
        .zip(&out[1][0])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        peak < 1.0e-6,
        "top-level stems should null against MainDry, residual {peak}"
    );
    assert!(out[2][0].len() == out[4][0].len() && out[4][0].len() == out[5][0].len());
    assert!(
        out[3][0].iter().sum::<f32>() > 0.0,
        "group children can be exported too"
    );
}

#[test]
fn delay_compensation_lines_every_tap_up_with_the_timeline() {
    // Track 1 runs through a 300-frame latent plugin, track 2 dry; both click at frame 100.
    let mut lib = Library::new();
    lib.insert("click.wav".into(), media(impulse(400, 100)));
    let mut wet = audio(1, "click.wav", 400, 0.0);
    wet.inserts = vec![insert(50)];
    let dry = audio(2, "click.wav", 400, 0.0);
    let (latent, _) = Latent::new(300);
    let plugins: HashMap<u32, Box<dyn Processor>> =
        HashMap::from([(50, Box::new(latent) as Box<dyn Processor>)]);
    let points = vec![Point::Main, Point::Stem(1), Point::Stem(2), Point::Chain(1)];
    let out = render(
        &[wet, dry],
        &lib,
        plugins,
        points,
        Plan {
            frames: 1000,
            tail: 0,
            block: 4096,
        },
    );
    let peak_at = |side: &[f32]| {
        side.iter()
            .enumerate()
            .filter(|(_, x)| x.abs() > 1e-6)
            .map(|(i, x)| (i, *x))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        peak_at(&out[0][0]),
        vec![(100, 2.0)],
        "the mixdown: both clicks land together at frame 100"
    );
    for (k, tap) in out.iter().enumerate().skip(1) {
        assert_eq!(
            peak_at(&tap[0]),
            vec![(100, 1.0)],
            "tap {k} aligned to the timeline"
        );
    }
}

#[test]
fn a_midi_track_plays_its_notes_on_their_frames() {
    let (seq, mut notes) = Sequenced::new(Box::new(Clicker));
    notes.publish(
        vec![
            Timed::new(480, 960, 60, 1.0),
            Timed::new(30_000, 31_000, 64, 0.5),
        ],
        vec![],
        vec![],
    );
    let mut t = Track::new(1, Kind::Midi, "Keys".into());
    t.inserts = vec![insert(60)];
    let plugins: HashMap<u32, Box<dyn Processor>> =
        HashMap::from([(60, Box::new(seq) as Box<dyn Processor>)]);
    let out = render(
        &[t],
        &Library::new(),
        plugins,
        vec![Point::Main],
        Plan {
            frames: 40_000,
            tail: 0,
            block: 4096,
        },
    );
    let clicks: Vec<usize> = out[0][0]
        .iter()
        .enumerate()
        .filter(|(_, x)| **x != 0.0)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(clicks, vec![480, 30_000]);
}

/// A stateful stub plugin: its output depends on every frame it has run
/// (an LFO, an oscillator), until a reset. As an instrument it sounds by
/// itself; as an effect it scales its input.
struct Drifting {
    at: u32,
    instrument: bool,
}

impl Processor for Drifting {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn reset(&mut self) {
        self.at = 0;
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            let phase = (self.at % 97) as f32 / 97.0;
            for (c, o) in cx.outputs.iter_mut().enumerate() {
                o[i] = if self.instrument {
                    0.5 * phase
                } else {
                    cx.inputs[c % cx.inputs.len()][i] * phase
                };
            }
            self.at += 1;
        }
    }
}

#[test]
fn a_render_plays_every_plugin_from_a_fresh_start() {
    let mut lib = Library::new();
    lib.insert("tone.wav".into(), media(vec![0.5; 3000]));
    let mut fx = audio(1, "tone.wav", 3000, 0.0);
    fx.inserts = vec![insert(10)];
    // An instrument reaches the engine inside its sequencer.
    let (seq, _notes) = Sequenced::new(Box::new(Drifting {
        at: 0,
        instrument: true,
    }));
    let mut keys = Track::new(2, Kind::Midi, "Keys".into());
    keys.inserts = vec![insert(20)];
    let plugins: HashMap<u32, Box<dyn Processor>> = HashMap::from([
        (
            10,
            Box::new(Drifting {
                at: 0,
                instrument: false,
            }) as Box<dyn Processor>,
        ),
        (20, Box::new(seq) as Box<dyn Processor>),
    ]);
    let plan = Plan {
        frames: 4000,
        tail: 0,
        block: 1024,
    };
    let mut r = Rendering::new(
        &[fx, keys],
        &lib,
        plugins,
        vec![Point::Stem(1), Point::Stem(2)],
        128,
        crate::channel_strip::Master {
            limiter: false,
            ..Default::default()
        },
    );
    let first = r.render(plan);
    assert!(first.iter().all(|tap| tap[0].iter().any(|&x| x != 0.0)));
    // Live, stopped, the plugins run on (as Bloom's do) between renders.
    r.h.transport(TransportCommand::Stop);
    for _ in 0..37 {
        r.engine.process(&[], &mut [], 128);
    }
    let second = r.render(plan);
    for (k, (a, b)) in first.iter().zip(&second).enumerate() {
        assert!(a == b, "tap {k}: the second render sounds as the first");
    }
}

#[test]
fn a_frozen_track_plays_its_freeze_with_its_plugins_parked() {
    let mut lib = Library::new();
    lib.insert("clip.wav".into(), media(vec![0.25; 500]));
    lib.insert("freeze.wav".into(), media(impulse(600, 10)));
    // The clip starts at beat 1 (24 000 frames): the freeze plays from there.
    let mut t = audio(1, "clip.wav", 500, 1.0);
    t.inserts = vec![insert(70)];
    t.frozen = Some("freeze.wav".into());
    let (latent, calls) = Latent::new(64);
    let plugins: HashMap<u32, Box<dyn Processor>> =
        HashMap::from([(70, Box::new(latent) as Box<dyn Processor>)]);
    let out = render(
        &[t],
        &lib,
        plugins,
        vec![Point::Main],
        Plan {
            frames: 25_000,
            tail: 0,
            block: 4096,
        },
    );
    let hits: Vec<(usize, f32)> = out[0][0]
        .iter()
        .enumerate()
        .filter(|(_, x)| **x != 0.0)
        .map(|(i, x)| (i, *x))
        .collect();
    assert_eq!(
        hits,
        vec![(24_010, 1.0)],
        "the freeze, not the clip through the chain"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "the parked plugin never ran"
    );
}

#[test]
fn a_song_tail_runs_until_silence() {
    // A 300-frame plugin delay pushes the click past the range end: the tail keeps it.
    let mut lib = Library::new();
    lib.insert("click.wav".into(), media(impulse(100, 50)));
    let mut t = audio(1, "click.wav", 100, 0.0);
    t.inserts = vec![insert(80)];
    let (latent, _) = Latent::new(300);
    let plugins: HashMap<u32, Box<dyn Processor>> =
        HashMap::from([(80, Box::new(latent) as Box<dyn Processor>)]);
    let out = render(
        &[t],
        &lib,
        plugins,
        vec![Point::Chain(1)],
        Plan {
            frames: 100,
            tail: 48_000,
            block: 4096,
        },
    );
    assert_eq!(
        out[0][0].len(),
        100,
        "compensated, the click is inside the range; the silent tail is dropped"
    );
    assert_eq!(out[0][0][50], 1.0);
}

/// Distinct left/right signals on each bus; every crossed wire is measurable.
struct PairMarkers;

impl Processor for PairMarkers {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        assert_eq!(cx.outputs.len(), 12);
        for (channel, out) in cx.outputs.iter_mut().enumerate() {
            out[..cx.frames].fill((channel + 1) as f32 / 64.0);
        }
    }
}

#[test]
#[allow(clippy::needless_range_loop)] // c is a channel, checked across all six buses
fn separate_instrument_pairs_reach_only_their_receivers_in_the_playback_and_export_graph() {
    let mut kit = Track::new(1, Kind::Midi, "Kit".into());
    kit.inserts.push(Insert {
        stereo_outputs: 6,
        ..insert(2)
    });
    let mut tracks: Vec<_> = (0..6u8)
        .map(|bus| {
            let mut t = Track::new(10 + u32::from(bus), Kind::Audio, format!("Bus {bus}"));
            t.plugin_input = Some(crate::session::PluginInput {
                track: kit.id,
                insert: 2,
                bus,
            });
            t
        })
        .collect();
    // Receivers may precede their source; their faders and return sends stay independent.
    tracks.push(kit);
    let get = |tracks: &[Track], points| {
        render(
            tracks,
            &Library::new(),
            HashMap::from([(2, Box::new(PairMarkers) as Box<dyn Processor>)]),
            points,
            Plan {
                frames: 64,
                tail: 0,
                block: 4096,
            },
        )
    };
    let out = get(
        &tracks,
        [Point::Main]
            .into_iter()
            .chain(tracks.iter().map(|t| Point::Stem(t.id)))
            .collect(),
    );
    for c in 0..2usize {
        let mut total = 0.0;
        for bus in 0..6 {
            let expected = (bus * 2 + c + 1) as f32 / 64.0;
            assert!(out[1 + bus][c].iter().all(|&v| (expected - v).abs() < 1e-6));
            total += expected;
        }
        assert!(out[0][c].iter().all(|&v| (total - v).abs() < 1e-6));
        assert!(out[7][c].iter().all(|&v| v == 0.0));
    }
    tracks[4].solo = true;
    assert_eq!(get(&tracks, vec![Point::Main])[0][0][30], 9.0 / 64.0);
    tracks[4].solo = false;
    tracks[6].mute = true;
    assert_eq!(get(&tracks, vec![Point::Main])[0][0][30], 0.0);
}

#[test]
fn the_main_limiter_holds_a_hot_mix_under_its_ceiling_in_true_peak() {
    // +12 dB over full scale: a 997 Hz tone plus a near-Nyquist one whose
    // peaks fall between samples, on both tracks (summed further).
    let hot: Vec<f32> = (0..24_000)
        .map(|i| {
            let t = i as f32 / SR as f32;
            2.6 * (std::f32::consts::TAU * 997.0 * t).sin()
                + 1.4 * (std::f32::consts::TAU * 21_000.0 * t + 0.3).sin()
        })
        .collect();
    let mut lib = Library::new();
    lib.insert("hot.wav".into(), media(hot));
    let tracks = [
        audio(1, "hot.wav", 24_000, 0.0),
        audio(2, "hot.wav", 24_000, 0.0),
    ];
    let on = crate::channel_strip::Master::default();
    assert!(
        on.limiter && on.ceiling_db == -1.0,
        "on at -1 dBTP by default"
    );
    let out = render_main(
        &tracks,
        &lib,
        HashMap::new(),
        vec![Point::Main],
        (
            Plan {
                frames: 24_000,
                tail: 0,
                block: 4096,
            },
            128,
        ),
        on,
    );
    // The limiter holds BS.1770-4's true peak, 4 points per sample, so
    // that is the meter it is read with.
    let true_peak = |out: &[Vec<f32>]| {
        TruePeak::default()
            .measure(&[&out[0], &out[1]], SR)
            .unwrap()
    };
    let tp = true_peak(&out[0]);
    assert!(
        tp <= -1.0 + 0.02,
        "true peak {tp:.3} dBTP over the -1 dBTP ceiling"
    );
    assert!(
        tp > -3.0,
        "the limiter holds the level near the ceiling, not far under ({tp:.2})"
    );
    let lower = render_main(
        &tracks,
        &lib,
        HashMap::new(),
        vec![Point::Main],
        (
            Plan {
                frames: 24_000,
                tail: 0,
                block: 4096,
            },
            128,
        ),
        crate::channel_strip::Master {
            ceiling_db: -6.0,
            ..on
        },
    );
    let tp6 = true_peak(&lower[0]);
    assert!(
        tp6 <= -6.0 + 0.02 && tp6 > -8.0,
        "a -6 dBTP ceiling: {tp6:.3}"
    );
}

#[test]
fn the_main_limiter_is_delay_compensated_and_transparent_below_its_ceiling() {
    // A click well under the ceiling lands on its own frame at its own level:
    // the limiter's lookahead is counted by the graph's delay compensation.
    let mut lib = Library::new();
    let mut click = impulse(400, 100);
    click[100] = 0.5;
    lib.insert("click.wav".into(), media(click));
    let out = render_main(
        &[audio(1, "click.wav", 400, 0.0)],
        &lib,
        HashMap::new(),
        vec![Point::Main],
        (
            Plan {
                frames: 1000,
                tail: 0,
                block: 4096,
            },
            128,
        ),
        Default::default(),
    );
    let hits: Vec<(usize, f32)> = out[0][0]
        .iter()
        .enumerate()
        .filter(|(_, x)| x.abs() > 1e-6)
        .map(|(i, x)| (i, *x))
        .collect();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].0, 100);
    assert!((hits[0].1 - 0.5).abs() < 1e-5, "{hits:?}");
}

#[test]
fn a_return_sends_into_a_later_return() {
    let tone: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.05).sin() * 0.8).collect();
    let mut lib = Library::new();
    lib.insert("tone.wav".into(), media(tone));
    let mut t = audio(1, "tone.wav", 1000, 0.0);
    t.sends.insert(2, 0.0);
    let mut a = Track::new(2, Kind::Return, "A".into());
    a.sends.insert(3, 0.0);
    let b = Track::new(3, Kind::Return, "B".into());
    let out = render(
        &[t, a, b],
        &lib,
        HashMap::new(),
        vec![Point::Stem(2), Point::Stem(3)],
        Plan {
            frames: 1000,
            tail: 0,
            block: 4096,
        },
    );
    let peak = |s: &[Vec<f32>; 2]| s.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(
        peak(&out[0]) > 0.1,
        "return A hears the track: {}",
        peak(&out[0])
    );
    assert!(
        peak(&out[1]) > 0.1,
        "return B hears return A's send: {}",
        peak(&out[1])
    );
}
