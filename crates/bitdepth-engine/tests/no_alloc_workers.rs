//! No thread allocates while the engine runs in steady state — the worker
//! threads included (also while helping processors fan out), which
//! assert_no_alloc (thread-local) cannot see.
//! A counting global allocator covers every thread; this file holds one
//! test so no other test allocates concurrently.

mod common;

use bitdepth_engine::{Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId};
use common::{Fan, Noise, OnePole};
use stave_alloc_count::{allocations_in, Counting, Threads};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn workers_do_not_allocate() {
    for workers in [2, 4] {
        let cfg = EngineConfig::new(48_000.0, 64).with_exec(ExecMode::Parallel { workers });
        let (mut h, mut a) = Engine::new(cfg);
        let mut g = GraphDesc::new();
        for t in 0..32u64 {
            g.add(NodeId(100 + t), 0, 2, Noise::new(t as u32))
                .add(NodeId(200 + t), 2, 2, OnePole::new(0.2, 2))
                .connect(NodeId(100 + t), NodeId(200 + t))
                .connect(NodeId(200 + t), NodeId(1));
        }
        // Two processors fanning out to the pool, so helpers run tasks too.
        for f in 0..2u64 {
            g.add(NodeId(300 + f), 0, 2, Fan::new(8, 5))
                .connect(NodeId(300 + f), NodeId(1));
        }
        g.add(NodeId(1), 2, 2, Gain::new(0.1)).set_output(NodeId(1));
        h.submit(g).unwrap();
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        let mut outs: [&mut [f32]; 2] = [&mut l[..], &mut r[..]];
        while !a.threads_ready() {
            std::thread::yield_now();
        }
        for _ in 0..20 {
            a.process(&[], &mut outs, 64);
        }
        let (allocations, ()) = allocations_in(Threads::All, || {
            for _ in 0..500 {
                a.process(&[], &mut outs, 64);
            }
        });
        assert_eq!(
            allocations, 0,
            "{workers} workers: allocations during steady state"
        );
        drop((h, a));
    }
}
