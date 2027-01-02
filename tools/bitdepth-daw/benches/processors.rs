//! What Bloom's own processors cost a block: the channel fader on each of
//! its paths (a manual value; an automation lane held while stopped, flat
//! while playing, and ramping), a playlist reading one clip, the channel
//! strip (EQ with two of its six bands set, alone and with the
//! compressor) and the main limiter under its ceiling. One
//! thread, 64-frame blocks, no clock in the work, so a run executes the
//! same instructions every time.
//!
//! `processors count ID BLOCKS` runs one for counting (cachegrind, or
//! `/usr/bin/time -l` on a Mac: the difference of two lengths is the cost
//! of a block); `cargo bench -p bitdepth-daw --bench processors` prints a
//! rough ns per block.

use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

use bitdepth_daw::channel_strip::{MainLimiter, Settings, Strip, CEILING_DB};
use bitdepth_daw::media::Audio;
use bitdepth_daw::processors::{Fader, Law, Playlist, Region};
use bitdepth_engine::automation::{Lane, Point};
use bitdepth_engine::{InlinePool, ProcessContext, Processor, Transport};

/// Frames per block.
const N: usize = 64;
const SAMPLE_RATE: f64 = 48_000.0;

/// One measured processor: `build` returns what runs block `k`.
struct Entry {
    id: &'static str,
    what: &'static str,
    build: fn() -> Box<dyn FnMut(u64)>,
}

/// Block `k` of `processor` over `input` on both sides.
fn runner(
    mut processor: impl Processor + 'static,
    input: Vec<f32>,
    playing: bool,
) -> Box<dyn FnMut(u64)> {
    processor.prepare(SAMPLE_RATE, N);
    let (mut l, mut r) = (vec![0.0; N], vec![0.0; N]);
    Box::new(move |k| {
        let ins: [&[f32]; 2] = [&input, &input];
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        processor.process(&mut ProcessContext {
            inputs: if input.is_empty() { &[] } else { &ins },
            outputs: &mut outs,
            frames: N,
            events: &[],
            transport: Transport {
                playing,
                // Stopped, the playhead stays where it is.
                position: if playing { k * N as u64 } else { 36_000 },
                ..Transport::default()
            },
            harmony: None,
            pool: &InlinePool,
        });
        black_box((&l, &r));
    })
}

/// A fader over a tone, its gain from `points` when there are any.
fn fader(points: &[Point], playing: bool) -> Box<dyn FnMut(u64)> {
    let lane = (!points.is_empty()).then(|| {
        let (mut writer, reader) = Lane::new(points.len());
        writer.publish(points).expect("a sorted, in-range lane");
        // The reader keeps the published list; the bench never edits it.
        drop(writer);
        reader
    });
    runner(
        Fader::new(0.7, 0.1, 1.0, Law::Volume).automated(lane, None),
        tone(),
        playing,
    )
}

/// A strip over a tone with the EQ on (two bands of six set) and the
/// compressor as `comp` says.
fn strip(comp: bool) -> Box<dyn FnMut(u64)> {
    let (strip, control) = Strip::new(Settings {
        eq: true,
        bands: [0., 3., 0., 0., -4., 0.],
        comp,
        ..Settings::default()
    });
    // Nothing is set while it runs.
    drop(control);
    runner(strip, tone(), true)
}

/// The tone every effect here is fed.
fn tone() -> Vec<f32> {
    (0..N).map(|i| (i as f32 * 0.37).sin() * 0.5).collect()
}

/// A ramp a beat, up and down, for longer than any run.
fn ramps() -> Vec<Point> {
    (0..=4096)
        .map(|i| Point::linear(f64::from(i), if i % 2 == 0 { 0.4 } else { 0.9 }))
        .collect()
}

const PROCESSORS: &[Entry] = &[
    Entry {
        id: "fader-manual",
        what: "a fader at a manual gain and pan",
        build: || fader(&[], true),
    },
    Entry {
        id: "fader-held",
        what: "a fader whose gain lane is held at the playhead (stopped)",
        build: || fader(&ramps(), false),
    },
    Entry {
        id: "fader-flat",
        what: "a fader playing through a flat stretch of its gain lane",
        build: || fader(&[Point::linear(0.0, 0.8), Point::linear(1e9, 0.8)], true),
    },
    Entry {
        id: "fader-ramp",
        what: "a fader playing through a ramp of its gain lane",
        build: || fader(&ramps(), true),
    },
    Entry {
        id: "playlist",
        what: "a playlist inside one stereo clip held in memory",
        build: || {
            let side = || (0..1 << 16).map(|i| (i as f32 * 0.01).sin()).collect();
            let audio = Audio::resident(vec![side(), side()]);
            let region = Region {
                audio,
                start: 0,
                offset: 0,
                len: 1 << 16,
                fade_in: 0,
                fade_out: 0,
                gain: 1.0,
            };
            let mut run = runner(Playlist::new(vec![region]), Vec::new(), true);
            // Stay inside the clip: 1,000 blocks of it, over and over.
            Box::new(move |k| run(k % 1000))
        },
    },
    Entry {
        id: "strip-eq",
        what: "a channel strip: EQ with two of its six bands set",
        build: || strip(false),
    },
    Entry {
        id: "strip-eq-comp",
        what: "a channel strip: the same EQ and the compressor",
        build: || strip(true),
    },
    Entry {
        id: "limiter",
        what: "the main limiter over a tone under its ceiling",
        build: || runner(MainLimiter::new(CEILING_DB, false), tone(), true),
    },
];

/// Rough nanoseconds per block over about `seconds`.
fn run_for(entry: &Entry, seconds: f64) -> f64 {
    let mut run = (entry.build)();
    let (t0, mut blocks) = (Instant::now(), 0u64);
    while t0.elapsed().as_secs_f64() < seconds {
        for _ in 0..1024 {
            run(blocks);
            blocks += 1;
        }
    }
    t0.elapsed().as_secs_f64() / blocks as f64 * 1e9
}

const USAGE: &str = "usage: processors list | count ID BLOCKS | --bench";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["list"] => {
            for e in PROCESSORS {
                println!("{}\t{N}\t{}", e.id, e.what);
            }
        }
        ["count", id, blocks] => {
            let entry = PROCESSORS.iter().find(|e| e.id == *id);
            let (Some(entry), Ok(blocks)) = (entry, blocks.parse::<u64>()) else {
                eprintln!(
                    "processors: no {id} (see `processors list`), or {blocks} is not a count"
                );
                return ExitCode::from(2);
            };
            let mut run = (entry.build)();
            (0..blocks).for_each(&mut run);
        }
        // `cargo bench` passes --bench (and maybe a filter after it).
        ["--bench", filter @ ..] => {
            for e in PROCESSORS.iter().filter(|e| {
                filter
                    .iter()
                    .all(|f| f.starts_with('-') || e.id.contains(f))
            }) {
                println!(
                    "  {:<14} {:>8.0} ns/block  {}",
                    e.id,
                    run_for(e, 0.5),
                    e.what
                );
            }
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
