//! Schedules swapped in while another thread is processing.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, SubmitError, WaitStrategy,
};
use common::Counter;

/// The counter is always kept; the variant changes what sits after it.
fn variant(k: usize, first: bool) -> GraphDesc {
    let mut g = GraphDesc::new();
    if first {
        g.add(NodeId(1), 0, 1, Counter { count: 0 });
    } else {
        g.keep(NodeId(1), 0, 1);
    }
    if k % 2 == 0 {
        g.add(NodeId(2), 1, 1, Gain::new(1.0))
            .connect(NodeId(1), NodeId(2))
            .set_output(NodeId(2));
    } else {
        // Fan-out into two fresh unity gains, one inverted twice: still the count.
        g.add(NodeId(3), 1, 1, Gain::new(1.0))
            .add(NodeId(4), 1, 1, Gain::new(-1.0))
            .add(NodeId(5), 1, 1, Gain::new(-1.0))
            .add(NodeId(6), 1, 1, Gain::new(0.5))
            .connect(NodeId(1), NodeId(3))
            .connect(NodeId(1), NodeId(4))
            .connect(NodeId(4), NodeId(5))
            .connect(NodeId(3), NodeId(6))
            .connect(NodeId(5), NodeId(6))
            .set_output(NodeId(6));
    }
    g
}

fn swap_while_processing(exec: ExecMode) {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
    h.submit(variant(0, true)).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let submitter = thread::spawn(move || {
        for k in 1..300 {
            loop {
                match h.submit(variant(k, false)) {
                    Ok(_) => break,
                    Err(SubmitError::QueueFull) => thread::yield_now(),
                    Err(e) => panic!("{e}"),
                }
            }
            thread::yield_now();
        }
        flag.store(true, Ordering::Release);
        h
    });
    let mut out = [0.0f32; 64];
    let mut blocks = 0u32;
    loop {
        let finished = done.load(Ordering::Acquire);
        a.process(&[], &mut [&mut out[..]], 64);
        blocks += 1;
        // Output is the counter's running count in every variant.
        assert_eq!(
            out[0],
            blocks as f32,
            "block {blocks}, generation {}",
            a.generation()
        );
        if finished && blocks > 10 {
            break;
        }
    }
    let _h = submitter.join().unwrap();
    // A full retirement ring defers adoption until the collector drains it.
    for _ in 0..1000 {
        if a.generation() == 300 {
            break;
        }
        a.process(&[], &mut [&mut out[..]], 64);
        blocks += 1;
        assert_eq!(out[0], blocks as f32);
        thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(a.generation(), 300, "every schedule adopted");
}

#[test]
fn swap_serial() {
    swap_while_processing(ExecMode::Serial);
}

#[test]
fn swap_parallel_spin() {
    swap_while_processing(ExecMode::Parallel {
        workers: 4,
        wait: WaitStrategy::Spin,
    });
}

#[test]
fn swap_parallel_park() {
    swap_while_processing(ExecMode::Parallel {
        workers: 3,
        wait: WaitStrategy::Park,
    });
}
