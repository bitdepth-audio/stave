//! Parallel output equals serial output bit for bit on random graphs.

mod common;

use bitdepth_engine::{Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, WaitStrategy};
use common::{Latent, Noise, OnePole};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A random DAG: sources, gains, latent plug-ins and filters with random
/// widths, fan-in, fan-out and live flags, all sinks summed into node 0.
fn random_graph(seed: u64) -> GraphDesc {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let n = 8 + r.below(40) as usize;
    let mut g = GraphDesc::new();
    let mut outs = vec![0usize; n];
    let mut has_succ = vec![false; n];
    let mut edges = Vec::new();
    for v in 0..n {
        let mut preds: Vec<usize> = (0..r.below(4).min(v as u64))
            .map(|_| r.below(v as u64) as usize)
            .collect();
        preds.sort_unstable();
        preds.dedup();
        let width = 1 + r.below(2) as usize;
        let id = NodeId(v as u64 + 1);
        if preds.is_empty() {
            g.add(id, 0, width, Noise::new(v as u32 + seed as u32));
        } else {
            let ins = 1 + r.below(2) as usize;
            match r.below(3) {
                0 => g.add(id, ins, width, Gain::new(0.25 + r.below(8) as f32 * 0.125)),
                1 => g.add(
                    id,
                    ins,
                    width,
                    Latent::new(width, [0, 3, 64, 150][r.below(4) as usize]),
                ),
                _ => g.add(
                    id,
                    ins,
                    width,
                    OnePole::new(0.1 + r.below(5) as f32 * 0.15, width),
                ),
            };
            for &u in &preds {
                edges.push((u, v));
                has_succ[u] = true;
            }
        }
        if r.below(6) == 0 {
            g.set_live(id, true);
        }
        outs[v] = width;
    }
    for (u, v) in edges {
        g.connect(NodeId(u as u64 + 1), NodeId(v as u64 + 1));
    }
    g.add(NodeId(0), 2, 2, Gain::new(1.0)).set_output(NodeId(0));
    for v in (0..n).filter(|&v| !has_succ[v]) {
        g.connect(NodeId(v as u64 + 1), NodeId(0));
    }
    g
}

fn render_with(exec: ExecMode, seed: u64) -> Vec<u32> {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    h.submit(random_graph(seed)).unwrap();
    let mut bits = Vec::new();
    let mut bufs = [vec![0.0f32; 64], vec![0.0f32; 64]];
    for b in 0..30 {
        let frames = [64, 17, 64, 1, 33][b % 5];
        let [l, rr] = &mut bufs;
        let mut outs: [&mut [f32]; 2] = [&mut l[..frames], &mut rr[..frames]];
        a.process(&[], &mut outs, frames);
        bits.extend(outs.iter().flat_map(|o| o.iter().map(|x| x.to_bits())));
    }
    bits
}

#[test]
fn parallel_matches_serial_bit_for_bit() {
    let modes = [
        ExecMode::Parallel {
            workers: 1,
            wait: WaitStrategy::Spin,
        },
        ExecMode::Parallel {
            workers: 4,
            wait: WaitStrategy::Spin,
        },
        ExecMode::Parallel {
            workers: 3,
            wait: WaitStrategy::SpinYield,
        },
        ExecMode::Parallel {
            workers: 4,
            wait: WaitStrategy::HYBRID,
        },
        ExecMode::Parallel {
            workers: 2,
            wait: WaitStrategy::Park,
        },
    ];
    for seed in 1..=24u64 {
        let serial = render_with(ExecMode::Serial, seed);
        assert!(
            serial.iter().any(|&b| b != 0),
            "seed {seed}: graph produced silence"
        );
        for mode in modes {
            assert!(
                render_with(mode, seed) == serial,
                "seed {seed} {mode:?} differs from serial"
            );
        }
    }
}
