//! Processors run in flush-to-zero mode on every thread the engine runs
//! them on: the thread that calls `process` (for the length of the call)
//! and the pool workers.
#![cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::common::{render, render_until_helped, thread_tag};
use bitdepth_engine::ftz::FlushToZero;
use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, ProcessContext, Processor, ThreadHooks,
};

/// What the processors of one graph saw of their threads' mode.
#[derive(Default)]
struct Seen {
    /// Calls made with the mode on.
    on: AtomicU32,
    /// Calls made with it off.
    off: AtomicU32,
    /// The threads that made a call.
    threads: Mutex<HashSet<usize>>,
}

/// Notes its thread and the thread's mode on every call, halves the
/// smallest normal float (a subnormal unless the mode is on), and
/// busy-waits `spin` so the pool has time to share a block out.
struct Reads {
    seen: Arc<Seen>,
    spin: Duration,
}

impl Processor for Reads {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let half = std::hint::black_box(f32::MIN_POSITIVE) * std::hint::black_box(0.5);
        let counter = if FlushToZero::engaged() && half == 0.0 {
            &self.seen.on
        } else {
            &self.seen.off
        };
        counter.fetch_add(1, Ordering::Relaxed);
        self.seen.threads.lock().unwrap().insert(thread_tag());
        let until = Instant::now() + self.spin;
        while Instant::now() < until {
            std::hint::spin_loop();
        }
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(half);
        }
    }
}

/// Eight `Reads` sources into one output.
fn graph(seen: &Arc<Seen>, spin: Duration) -> GraphDesc {
    let mut g = GraphDesc::new();
    g.add(NodeId(0), 2, 2, Gain::new(1.0)).set_output(NodeId(0));
    for k in 1..=8 {
        let reads = Reads {
            seen: seen.clone(),
            spin,
        };
        g.add(NodeId(k), 0, 2, reads);
        g.connect(NodeId(k), NodeId(0));
    }
    g
}

#[test]
fn the_callback_runs_flushed_to_zero_and_leaves_its_thread_as_it_found_it() {
    for exec in [ExecMode::Serial, ExecMode::Parallel { workers: 4 }] {
        // A thread of its own: the mode it starts in is the default (off).
        std::thread::spawn(move || {
            assert!(!FlushToZero::engaged(), "a new thread starts with it off");
            let seen = Arc::new(Seen::default());
            let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64).with_exec(exec));
            h.submit(graph(&seen, Duration::ZERO)).unwrap();
            render(&mut a, 16, 64, 2);
            assert_eq!(seen.on.load(Ordering::Relaxed), 16 * 8, "{exec:?}");
            assert_eq!(seen.off.load(Ordering::Relaxed), 0, "{exec:?}");
            assert!(
                !FlushToZero::engaged(),
                "{exec:?}: the caller's mode is back after `process`"
            );
        })
        .join()
        .unwrap();
    }
}

#[test]
fn every_pool_worker_runs_flushed_to_zero() {
    let hooked = Arc::new(Mutex::new(Vec::new()));
    let record = |hooked: &Arc<Mutex<Vec<(usize, bool)>>>| {
        let hooked = hooked.clone();
        ThreadHooks {
            on_worker_start: Arc::new(move |i| {
                hooked.lock().unwrap().push((i, FlushToZero::engaged()));
            }),
        }
    };
    let mut cfg = EngineConfig::new(48_000.0, 64).with_exec(ExecMode::Parallel { workers: 4 });
    cfg.hooks = record(&hooked);
    let (mut h, mut a) = Engine::new(cfg);
    // The device layer replaces the hooks when it attaches a stream.
    a.rehook(record(&hooked));
    let mut hooked = hooked.lock().unwrap().clone();
    hooked.sort_unstable();
    let on = |i| [(i, true), (i, true)];
    assert_eq!(hooked, [on(1), on(2), on(3)].concat());

    let seen = Arc::new(Seen::default());
    h.submit(graph(&seen, Duration::from_micros(100))).unwrap();
    // Until the workers have run some of the processors.
    let blocks = render_until_helped(&mut a, |threads| {
        threads.extend(seen.threads.lock().unwrap().iter());
    });
    assert_eq!(seen.on.load(Ordering::Relaxed) as usize, blocks * 8);
    assert_eq!(seen.off.load(Ordering::Relaxed), 0);
}
