//! Processors fanning work out through `ProcessContext::pool`: every
//! task runs once, idle workers help, concurrent and nested fan-outs
//! finish, nothing allocates, and output matches serial bit for bit.

mod common;

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use bitdepth_engine::{
    AudioEngine, Engine, EngineConfig, EngineHandle, ExecMode, Gain, GraphDesc, NodeId,
    WaitStrategy,
};
use common::{Fan, Noise};

#[global_allocator]
static A: AllocDisabler = AllocDisabler;

const PARALLEL: [ExecMode; 4] = [
    ExecMode::Parallel {
        workers: 4,
        wait: WaitStrategy::Spin,
    },
    ExecMode::Parallel {
        workers: 4,
        wait: WaitStrategy::SpinYield,
    },
    ExecMode::Parallel {
        workers: 4,
        wait: WaitStrategy::HYBRID,
    },
    ExecMode::Parallel {
        workers: 3,
        wait: WaitStrategy::Park,
    },
];

/// `tracks` chains of noise → `fans[t]` → master (node 1, the output).
fn graph(fans: Vec<Fan>) -> GraphDesc {
    let mut g = GraphDesc::new();
    for (t, fan) in fans.into_iter().enumerate() {
        let (src, f) = (NodeId(100 + t as u64), NodeId(200 + t as u64));
        g.add(src, 0, 2, Noise::new(t as u32 + 1))
            .add(f, 2, 2, fan)
            .connect(src, f)
            .connect(f, NodeId(1));
    }
    g.add(NodeId(1), 2, 2, Gain::new(0.5)).set_output(NodeId(1));
    g
}

fn engine(exec: ExecMode) -> (EngineHandle, AudioEngine) {
    let (h, a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    while !a.threads_ready() {
        std::thread::yield_now();
    }
    (h, a)
}

/// Render `n` blocks of varying size, appending the output bits to
/// `bits` if given (only then does this allocate).
fn blocks(a: &mut AudioEngine, n: usize, mut bits: Option<&mut Vec<u32>>) {
    let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
    for b in 0..n {
        let frames = [64, 17, 64, 1, 33][b % 5];
        let mut outs: [&mut [f32]; 2] = [&mut l[..frames], &mut r[..frames]];
        a.process(&[], &mut outs, frames);
        if let Some(bits) = bits.as_deref_mut() {
            bits.extend(outs.iter().flat_map(|o| o.iter().map(|x| x.to_bits())));
        }
    }
}

#[test]
fn every_task_runs_once_per_call() {
    let modes = [
        ExecMode::Serial,
        ExecMode::Parallel {
            workers: 1,
            wait: WaitStrategy::Spin,
        },
    ];
    for exec in modes.into_iter().chain(PARALLEL) {
        let fan = Fan::new(16, 0);
        let hits = fan.hits.clone();
        let (mut h, mut a) = engine(exec);
        h.submit(graph(vec![fan])).unwrap();
        blocks(&mut a, 50, None);
        // Two output channels: two fan-outs per block.
        assert!(
            hits.iter().all(|x| x.load(Ordering::Relaxed) == 100),
            "{exec:?}: {hits:?}"
        );
    }
}

#[test]
fn idle_workers_help() {
    for exec in PARALLEL {
        let fan = Fan::new(8, 100);
        let threads = fan.threads.clone();
        let (mut h, mut a) = engine(exec);
        h.submit(graph(vec![fan])).unwrap();
        let mut seen = HashSet::new();
        for _ in 0..20 {
            blocks(&mut a, 1, None);
            seen.extend(threads.iter().map(|t| t.load(Ordering::Relaxed)));
        }
        assert!(seen.len() > 1, "{exec:?}: every task ran on one thread");
    }
}

#[test]
fn concurrent_and_nested_fan_outs_finish() {
    for exec in PARALLEL {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            // Four busy workers, every one fanning out at once, tasks
            // fanning out again inside.
            let fans: Vec<Fan> = (0..8)
                .map(|t| {
                    if t % 2 == 0 {
                        Fan::new(8, 20).nested()
                    } else {
                        Fan::new(8, 20)
                    }
                })
                .collect();
            let hits: Vec<_> = fans.iter().map(|f| f.hits.clone()).collect();
            let (mut h, mut a) = engine(exec);
            h.submit(graph(fans)).unwrap();
            blocks(&mut a, 100, None);
            let _ = tx.send(
                hits.iter()
                    .all(|hs| hs.iter().all(|x| x.load(Ordering::Relaxed) == 200)),
            );
        });
        let ok = rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| panic!("{exec:?}: deadlock"));
        assert!(ok, "{exec:?}: a task ran the wrong number of times");
    }
}

#[test]
fn fan_out_does_not_allocate_on_the_audio_thread() {
    for exec in PARALLEL {
        let (mut h, mut a) = engine(exec);
        h.submit(graph((0..4).map(|_| Fan::new(8, 5)).collect()))
            .unwrap();
        blocks(&mut a, 5, None);
        assert_no_alloc(|| blocks(&mut a, 200, None));
    }
}

#[test]
fn fan_out_matches_serial_bit_for_bit() {
    let fans = || {
        (0..6)
            .map(|t| {
                if t == 3 {
                    Fan::new(5, 0).nested()
                } else {
                    Fan::new(3 + t, 0)
                }
            })
            .collect()
    };
    let render = |exec| {
        let (mut h, mut a) = engine(exec);
        h.submit(graph(fans())).unwrap();
        let mut bits = Vec::new();
        blocks(&mut a, 40, Some(&mut bits));
        bits
    };
    let serial = render(ExecMode::Serial);
    assert!(serial.iter().any(|&b| b != 0));
    for exec in PARALLEL {
        assert!(render(exec) == serial, "{exec:?} differs from serial");
    }
}
