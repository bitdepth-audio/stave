//! Transport loop: blocks are cut at the loop end and continue from its
//! start in the same callback, with exact positions, events, note-offs
//! and automation on each side of the wrap.

mod common;

use std::sync::{Arc, Mutex};

use bitdepth_engine::automation::{Lane, Point};
use bitdepth_engine::{
    AudioEngine, ClipPlayer, Engine, EngineConfig, EngineHandle, Event, EventKind, ExecMode, Gain,
    GraphDesc, NodeId, ProcessContext, Processor, TransportCommand, WaitStrategy,
};
use common::{looped_positions, ramp};

const RATE: f64 = 48_000.0;
const MAX_BLOCK: usize = 64;

/// A loop case: name, start position, region, callback sizes.
type Case = (&'static str, u64, (u64, u64), &'static [usize]);

/// One processed block: transport position, frames and events.
type Block = (u64, usize, Vec<Event>);

/// Records every block it processes; outputs silence.
struct Log(Arc<Mutex<Vec<Block>>>);

impl Processor for Log {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.0
            .lock()
            .unwrap()
            .push((cx.transport.position, cx.frames, cx.events.to_vec()));
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}

/// Outputs 1.0 on every channel.
struct Ones;

impl Processor for Ones {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(1.0);
        }
    }
}

fn engine(exec: ExecMode) -> (EngineHandle, AudioEngine) {
    Engine::new(EngineConfig::new(RATE, MAX_BLOCK).with_exec(exec))
}

/// A ramp clip into the output: the output is the transport position.
fn ramp_engine(len: usize) -> (EngineHandle, AudioEngine) {
    let (mut h, a) = engine(ExecMode::Serial);
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, ClipPlayer::new(ramp(len), 0))
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    (h, a)
}

/// A `Log` node as the output; returns its record.
fn log_engine() -> (EngineHandle, AudioEngine, Arc<Mutex<Vec<Block>>>) {
    let (mut h, a) = engine(ExecMode::Serial);
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Log(log.clone()))
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    (h, a, log)
}

/// Render callbacks of `sizes[i % len]` frames until `total` frames; mono.
fn render(a: &mut AudioEngine, sizes: &[usize], total: usize) -> Vec<f32> {
    let mut all = Vec::with_capacity(total);
    let mut buf = vec![0.0f32; *sizes.iter().max().unwrap()];
    let mut i = 0;
    while all.len() < total {
        let n = sizes[i % sizes.len()].min(total - all.len());
        a.process(&[], &mut [&mut buf[..n]], n);
        all.extend_from_slice(&buf[..n]);
        i += 1;
    }
    all
}

fn start(h: &mut EngineHandle, from: u64, region: Option<(u64, u64)>) {
    assert!(h.transport(TransportCommand::Loop(region)));
    assert!(h.transport(TransportCommand::Locate(from)));
    assert!(h.transport(TransportCommand::Play));
}

fn assert_positions(out: &[f32], want: &[u64], case: &str) {
    for (k, (x, p)) in out.iter().zip(want).enumerate() {
        assert_eq!(*x, *p as f32, "{case}: frame {k}");
    }
}

#[test]
fn clip_plays_continuously_across_many_wraps() {
    let cases: [Case; 6] = [
        ("wrap mid-block", 0, (100, 1000), &[64]),
        ("wrap on block edges", 0, (128, 1024), &[64]),
        ("start before the region", 0, (500, 777), &[64]),
        ("inside, odd callbacks", 300, (200, 431), &[37, 64, 200, 1]),
        ("loop shorter than a block", 5, (10, 30), &[64]),
        ("one-sample loop", 0, (7, 8), &[64, 200]),
    ];
    for (case, from, region, sizes) in cases {
        let (mut h, mut a) = ramp_engine(4096);
        start(&mut h, from, Some(region));
        let total = 20_000;
        let out = render(&mut a, sizes, total);
        let want = looped_positions(from, Some(region), total + 1);
        assert_positions(&out, &want, case);
        assert_eq!(h.position(), want[total], "{case}: handle position");
        assert_eq!(a.transport().loop_region, Some(region));
    }
}

#[test]
fn every_block_sees_its_exact_position() {
    let (mut h, mut a, log) = log_engine();
    let region = (10, 30);
    start(&mut h, 0, Some(region));
    render(&mut a, &[64], 64);
    let first: Vec<(u64, usize)> = log.lock().unwrap().iter().map(|b| (b.0, b.1)).collect();
    assert_eq!(first, [(0, 30), (10, 20), (10, 14)]);

    render(&mut a, &[64, 13, 200], 5_000);
    let blocks = log.lock().unwrap();
    let want = looped_positions(0, Some(region), 5_064 + 1);
    let mut frame = 0;
    for (k, (pos, frames, events)) in blocks.iter().enumerate() {
        assert_eq!(*pos, want[frame], "block {k}");
        assert!(*frames <= MAX_BLOCK);
        assert!(
            *pos + *frames as u64 <= region.1,
            "block {k} crosses the loop end"
        );
        // A block at the loop start follows a wrap (the first block, the
        // locate): exactly those open with AllNotesOff.
        let notes_off = events.first().map(|e| e.kind) == Some(EventKind::AllNotesOff);
        assert_eq!(notes_off, k == 0 || *pos == region.0, "block {k} at {pos}");
        frame += frames;
    }
}

#[test]
fn events_after_the_wrap_land_offset_into_the_next_block() {
    let (mut h, mut a, log) = log_engine();
    assert!(h.transport(TransportCommand::Loop(Some((0, 40)))));
    assert!(h.transport(TransportCommand::Play));
    let param = |value| EventKind::Param { index: 0, value };
    h.send_event(NodeId(1), Event::new(5, param(1.0)));
    h.send_event(NodeId(1), Event::new(40, param(2.0)));
    h.send_event(NodeId(1), Event::new(50, param(3.0)));
    render(&mut a, &[64], 64);
    let blocks = log.lock().unwrap();
    assert_eq!(blocks[0], (0, 40, vec![Event::new(5, param(1.0))]));
    let after = vec![
        Event::new(0, EventKind::AllNotesOff),
        Event::new(0, param(2.0)),
        Event::new(10, param(3.0)),
    ];
    assert_eq!(blocks[1], (0, 24, after));
    assert_eq!(blocks.len(), 2);
}

#[test]
fn automation_across_the_wrap_equals_pointwise() {
    // Beats at 120 BPM / 48 kHz: one beat is 24 000 samples.
    let points: Vec<Point> = (0..9)
        .map(|i| Point::curved(f64::from(i) * 0.25, ((i * 37) % 11) as f32 / 10.0, 0.5))
        .collect();
    let (mut w, r) = Lane::new(16);
    w.publish(&points).unwrap();
    let (mut pw, mut pointwise) = Lane::new(16);
    pw.publish(&points).unwrap();

    let (mut h, mut a) = engine(ExecMode::Serial);
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 1, Ones)
        .add(NodeId(2), 1, 1, Gain::with_automation(0.0, r, |v| v))
        .connect(NodeId(1), NodeId(2))
        .set_output(NodeId(2));
    h.submit(g).unwrap();
    let region = (10_000, 30_017);
    start(&mut h, 2_000, Some(region));
    let total = 100_000;
    let out = render(&mut a, &[64, 50], total);
    let want = looped_positions(2_000, Some(region), total);
    for (k, (x, p)) in out.iter().zip(&want).enumerate() {
        let v = pointwise.value_at(*p as f64 / 24_000.0).unwrap();
        assert!((x - v).abs() < 1e-5, "frame {k} at {p}: {x} vs {v}");
    }
}

#[test]
fn a_loop_set_past_its_end_plays_on() {
    let (mut h, mut a) = ramp_engine(20_000);
    start(&mut h, 5_000, Some((100, 200)));
    let out = render(&mut a, &[64], 10_000);
    assert_positions(&out, &looped_positions(5_000, None, 10_000), "past end");
    assert_eq!(h.position(), 15_000);
}

#[test]
fn loop_off_resumes_linear_time() {
    let (mut h, mut a) = ramp_engine(4096);
    let region = Some((100, 300));
    start(&mut h, 0, region);
    let looped = render(&mut a, &[64], 640);
    let want = looped_positions(0, region, 641);
    assert_positions(&looped, &want, "looping");
    assert!(h.transport(TransportCommand::Loop(None)));
    let linear = render(&mut a, &[64], 2_000);
    assert_positions(
        &linear,
        &looped_positions(want[640], None, 2_000),
        "loop off",
    );
    assert_eq!(a.transport().loop_region, None);
}

#[test]
fn empty_and_inverted_regions_are_ignored() {
    let (mut h, mut a) = ramp_engine(4096);
    let region = Some((100, 300));
    start(&mut h, 0, region);
    assert!(h.transport(TransportCommand::Loop(Some((300, 300)))));
    assert!(h.transport(TransportCommand::Loop(Some((400, 100)))));
    let out = render(&mut a, &[64], 3_000);
    assert_positions(&out, &looped_positions(0, region, 3_000), "ignored");
}

/// Clips at different offsets through automated gains, summed; looping
/// with events. Returns the stereo output.
fn mixed_run(exec: ExecMode) -> Vec<f32> {
    let (mut h, mut a) = engine(exec);
    let mut writers = Vec::new();
    let mut g = GraphDesc::new();
    for t in 0..6u64 {
        let (mut w, r) = Lane::new(8);
        w.publish(&[
            Point::linear(0.0, 0.1 * t as f32),
            Point::curved(0.5, 1.0, -0.5),
            Point::linear(1.0, 0.2),
        ])
        .unwrap();
        writers.push(w);
        let (clip, gain) = (NodeId(10 + t), NodeId(20 + t));
        g.add(
            clip,
            0,
            2,
            ClipPlayer::new(
                vec![ramp(30_000)[0].clone(), ramp(30_000)[0].clone()].into(),
                t * 77,
            ),
        )
        .add(gain, 2, 2, Gain::with_automation(0.5, r, |v| v))
        .connect(clip, gain)
        .connect(gain, NodeId(1));
    }
    g.add(NodeId(1), 2, 2, Gain::new(0.001))
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    start(&mut h, 1_000, Some((3_000, 9_031)));
    let mut out = Vec::new();
    let (mut l, mut r) = (vec![0.0f32; 200], vec![0.0f32; 200]);
    for i in 0..400 {
        if i % 7 == 0 {
            h.send_event(
                NodeId(1),
                Event::new(
                    33,
                    EventKind::Param {
                        index: Gain::PARAM_GAIN,
                        value: 0.001 * f64::from(i % 3 + 1),
                    },
                ),
            );
        }
        let n = [64, 200, 17][i as usize % 3];
        a.process(&[], &mut [&mut l[..n], &mut r[..n]], n);
        out.extend_from_slice(&l[..n]);
        out.extend_from_slice(&r[..n]);
    }
    out
}

#[test]
fn parallel_equals_serial_while_looping() {
    let serial = mixed_run(ExecMode::Serial);
    assert!(serial.iter().any(|x| *x != 0.0));
    for wait in [WaitStrategy::Spin, WaitStrategy::Park] {
        let parallel = mixed_run(ExecMode::Parallel { workers: 4, wait });
        assert!(
            serial
                .iter()
                .zip(&parallel)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "{wait:?}"
        );
    }
}
