//! The engine's own cost per block, on graphs whose processors do next
//! to nothing: a Bloom-shaped session with every insert a copy (playing,
//! at two block sizes, and stopped), a serial chain and a wide fan-in.
//! One thread, the serial executor, no device and no clock in the
//! processors, so a run executes the same instructions every time.
//!
//! `scripts/icount.sh` (suite `blocks`) counts them under cachegrind and
//! holds each graph to `blocks.icount`: instructions per block. `cargo
//! bench -p bitdepth-engine --bench blocks` prints a rough ns per block.

#[path = "../src/bin/bitdepth-bench/session.rs"]
mod session;

use std::process::ExitCode;
use std::time::Instant;

use bitdepth_engine::automation::LaneWriter;
use bitdepth_engine::{
    AudioEngine, Engine, EngineConfig, EngineHandle, Gain, GraphDesc, NodeId, TransportCommand,
};

use session::Session;

const SAMPLE_RATE: f64 = 48_000.0;

/// One measured graph.
struct Entry {
    id: &'static str,
    /// Frames per block.
    frames: usize,
    what: &'static str,
    build: fn() -> (GraphDesc, Vec<LaneWriter>),
}

const GRAPHS: &[Entry] = &[
    Entry {
        id: "session64",
        frames: 64,
        what: "64 tracks, 8 buses, 4 returns, sends, PDC, automation; inserts copy",
        build: || Session::new(64, 0, 0).build(),
    },
    Entry {
        id: "session64-256",
        frames: 256,
        what: "the same session at 256 frames: the per-sample part",
        build: || Session::new(64, 0, 0).build(),
    },
    Entry {
        id: "stopped64",
        frames: 64,
        what: "the same session with silent clips: idle-skip",
        build: || {
            let mut s = Session::new(64, 0, 0);
            s.silent = true;
            s.build()
        },
    },
    Entry {
        id: "chain64",
        frames: 64,
        what: "a one-track session into 64 gains in series: the cost of a node",
        build: || {
            let (mut g, lanes) = Session::new(1, 0, 0).build();
            let mut last = NodeId(1);
            for k in 0..64 {
                let id = NodeId(10_000 + k);
                g.add(id, 2, 2, Gain::new(0.99)).connect(last, id);
                last = id;
            }
            g.set_output(last);
            (g, lanes)
        },
    },
    Entry {
        id: "fanin64",
        frames: 64,
        what: "a one-track session fanned out to 64 gains and summed: the mix",
        build: || {
            let (mut g, lanes) = Session::new(1, 0, 0).build();
            let sum = NodeId(20_000);
            g.add(sum, 2, 2, Gain::new(1.0));
            for k in 0..64 {
                let id = NodeId(10_000 + k);
                g.add(id, 2, 2, Gain::new(0.5))
                    .connect(NodeId(1), id)
                    .connect(id, sum);
            }
            g.set_output(sum);
            (g, lanes)
        },
    },
];

/// A playing serial engine running `entry`'s graph, with what keeps it alive.
struct Rig {
    audio: AudioEngine,
    _handle: EngineHandle,
    _lanes: Vec<LaneWriter>,
    out: [Vec<f32>; 2],
    frames: usize,
}

impl Rig {
    fn new(entry: &Entry) -> Self {
        let (mut handle, audio) = Engine::new(EngineConfig::new(SAMPLE_RATE, entry.frames));
        let (graph, lanes) = (entry.build)();
        handle.submit(graph).expect("the graph compiles");
        handle.transport(TransportCommand::Play);
        Self {
            audio,
            _handle: handle,
            _lanes: lanes,
            out: [vec![0.0; entry.frames], vec![0.0; entry.frames]],
            frames: entry.frames,
        }
    }

    fn run(&mut self, blocks: usize) {
        let [l, r] = &mut self.out;
        let mut outs: [&mut [f32]; 2] = [l, r];
        for _ in 0..blocks {
            self.audio.process(&[], &mut outs, self.frames);
        }
        std::hint::black_box(&outs);
    }
}

/// Rough nanoseconds per block over about `seconds`.
fn run_for(entry: &Entry, seconds: f64) -> f64 {
    let mut rig = Rig::new(entry);
    rig.run(64);
    let (t0, mut blocks) = (Instant::now(), 0usize);
    while t0.elapsed().as_secs_f64() < seconds {
        rig.run(256);
        blocks += 256;
    }
    t0.elapsed().as_secs_f64() / blocks as f64 * 1e9
}

const USAGE: &str = "usage: blocks list | count ID BLOCKS | --bench";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["list"] => {
            for e in GRAPHS {
                println!("{}\t{}\t{}", e.id, e.frames, e.what);
            }
        }
        ["count", id, blocks] => {
            let entry = GRAPHS.iter().find(|e| e.id == *id);
            let (Some(entry), Ok(blocks)) = (entry, blocks.parse::<usize>()) else {
                eprintln!("blocks: no graph {id} (see `blocks list`), or {blocks} is not a count");
                return ExitCode::from(2);
            };
            Rig::new(entry).run(blocks);
        }
        // `cargo bench` passes --bench (and maybe a filter after it).
        ["--bench", filter @ ..] => {
            for e in GRAPHS.iter().filter(|e| {
                filter
                    .iter()
                    .all(|f| f.starts_with('-') || e.id.contains(f))
            }) {
                println!(
                    "  {:<16} {:>10.0} ns/block  {}",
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
