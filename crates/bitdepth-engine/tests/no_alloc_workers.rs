//! No thread allocates while the engine runs in steady state — the worker
//! threads included (also while helping processors fan out), which
//! assert_no_alloc (thread-local) cannot see.
//! A counting global allocator covers every thread; this file holds one
//! test so no other test allocates concurrently.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use bitdepth_engine::{Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, WaitStrategy};
use common::{Fan, Noise, OnePole};

struct Counting;

static ARMED: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator unchanged; only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static C: Counting = Counting;

#[test]
fn workers_do_not_allocate() {
    for wait in [
        WaitStrategy::Spin,
        WaitStrategy::Park,
        WaitStrategy::HYBRID,
        WaitStrategy::SpinYield,
    ] {
        let cfg =
            EngineConfig::new(48_000.0, 64).with_exec(ExecMode::Parallel { workers: 4, wait });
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
        ALLOCS.store(0, Ordering::SeqCst);
        ARMED.store(true, Ordering::SeqCst);
        for _ in 0..500 {
            a.process(&[], &mut outs, 64);
        }
        ARMED.store(false, Ordering::SeqCst);
        assert_eq!(
            ALLOCS.load(Ordering::SeqCst),
            0,
            "{wait:?}: allocations during steady state"
        );
        drop((h, a));
    }
}
