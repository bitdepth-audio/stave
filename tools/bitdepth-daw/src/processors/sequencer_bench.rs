//! The sequencer's audio-thread cost on a session without per-note
//! expression, idle (stopped) and playing: ten MIDI tracks of eight
//! 4-bar clips of sixteenths (as `studio/tempo_cost.rs`), each through
//! its own sequencer, 600 s at 64-frame blocks, in this thread's CPU
//! time. Ten runs each; mean ± sd. Run on a quiet machine with
//! `cargo test --release -p bitdepth-daw sequencer_cost -- --ignored --nocapture`.

use bitdepth_engine::{ProcessContext, Processor, Transport};

use super::Sequenced;
use crate::session::{Clip, Kind, Note, Track};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 64;

struct Sink;

impl Processor for Sink {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        std::hint::black_box(cx.events.len());
    }
}

fn track(i: u32) -> Track {
    let mut t = Track::new(i, Kind::Midi, format!("Keys {i}"));
    for c in 0..8u32 {
        let notes: Vec<Note> = (0..64)
            .map(|n| Note::new(f64::from(n) * 0.25, 0.25, 48 + (n % 24) as u8, 0.8))
            .collect();
        t.clips.push(Clip {
            id: i * 8 + c,
            name: String::new(),
            file: String::new(),
            start: f64::from(c) * 16.0,
            offset: 0.0,
            length: 16.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: notes.into(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
    }
    t
}

/// This thread's CPU time, seconds.
fn cpu() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write; the clock exists on macOS and Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

fn run(playing: bool) -> f64 {
    let mut seqs: Vec<Sequenced> = (0..10)
        .map(|i| {
            let (mut s, mut w) = Sequenced::new(Box::new(Sink));
            s.prepare(RATE, BLOCK);
            let (notes, expression, moves) = crate::plugins::timed(&track(i), 120.0, RATE);
            w.publish(notes, expression, moves);
            std::mem::forget(w);
            s
        })
        .collect();
    let pool = bitdepth_engine::InlinePool;
    let mut out = [vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]];
    // SEQUENCER_BENCH_SECONDS lengthens a run, for a profiler to sample.
    let seconds: f64 = std::env::var("SEQUENCER_BENCH_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600.0);
    let blocks = (seconds * RATE) as usize / BLOCK;
    let start = cpu();
    for b in 0..blocks {
        for s in &mut seqs {
            let mut outs: [&mut [f32]; 2] = {
                let [l, r] = &mut out;
                [l, r]
            };
            let mut cx = ProcessContext {
                inputs: &[],
                outputs: &mut outs,
                frames: BLOCK,
                events: &[],
                transport: Transport {
                    playing,
                    position: (b * BLOCK) as u64,
                    ..Transport::default()
                },
                harmony: None,
                pool: &pool,
            };
            s.process(&mut cx);
        }
    }
    cpu() - start
}

#[test]
#[ignore = "a benchmark: run with --release --ignored --nocapture"]
fn sequencer_cost() {
    for playing in [false, true] {
        let runs: Vec<f64> = (0..10).map(|_| run(playing) * 1e3).collect();
        let mean = runs.iter().sum::<f64>() / runs.len() as f64;
        let sd =
            (runs.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (runs.len() - 1) as f64).sqrt();
        println!(
            "sequencer_cost {}: {mean:.3} ± {sd:.3} ms CPU per 600 s (10 tracks, 64-frame blocks)",
            if playing { "playing" } else { "idle" }
        );
    }
}
