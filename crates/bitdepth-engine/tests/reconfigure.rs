//! Moving an engine to a new device without hardware: `reconfigure`
//! re-prepares processors, resizes buffers and reaches later compiles;
//! `rehook` re-runs the worker start hook on every worker.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::common::{render, thread_tag, Fan, Noise};
use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, GraphDesc, NodeId, ProcessContext, Processor, ThreadHooks,
};

/// What a `Watch` saw: every `prepare` and the largest block.
#[derive(Default)]
struct Seen {
    prepares: Vec<(f64, usize)>,
    max_frames: usize,
}

/// Passes input through, records `prepare` calls and block sizes, and
/// reports a latency of one sample per kHz of sample rate.
struct Watch {
    seen: Arc<Mutex<Seen>>,
    rate: f64,
}

impl Watch {
    fn new() -> (Self, Arc<Mutex<Seen>>) {
        let seen = Arc::new(Mutex::new(Seen::default()));
        (
            Self {
                seen: seen.clone(),
                rate: 0.0,
            },
            seen,
        )
    }
}

impl Processor for Watch {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.rate = sample_rate;
        self.seen
            .lock()
            .unwrap()
            .prepares
            .push((sample_rate, max_block));
    }
    fn latency(&self) -> u32 {
        (self.rate / 1000.0) as u32
    }
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let mut seen = self.seen.lock().unwrap();
        seen.max_frames = seen.max_frames.max(cx.frames);
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            out[..cx.frames].copy_from_slice(&cx.inputs[c][..cx.frames]);
        }
    }
}

fn graph(watch: Option<Watch>) -> GraphDesc {
    let mut g = GraphDesc::new();
    g.add(NodeId(10), 0, 2, Noise::new(3));
    match watch {
        Some(w) => g.add(NodeId(1), 2, 2, w),
        None => g.keep(NodeId(1), 2, 2),
    };
    g.connect(NodeId(10), NodeId(1)).set_output(NodeId(1));
    g
}

#[test]
fn reconfigure_reprepares_resizes_and_reaches_compiles() {
    for exec in [ExecMode::Serial, ExecMode::Parallel { workers: 3 }] {
        let (mut h, mut a) = Engine::new(EngineConfig::new(44_100.0, 64).with_exec(exec));
        let (watch, seen) = Watch::new();
        assert_eq!(h.submit(graph(Some(watch))).unwrap().output_latency, 44);
        render(&mut a, 4, 256, 2);
        assert_eq!(
            seen.lock().unwrap().max_frames,
            64,
            "256-frame calls run as 64-frame blocks"
        );

        a.reconfigure(96_000.0, 256);
        assert_eq!((a.sample_rate(), a.max_block()), (96_000.0, 256));
        assert_eq!(
            seen.lock().unwrap().prepares,
            vec![(44_100.0, 64), (96_000.0, 256)]
        );
        let cenv = h.compile_env();
        assert_eq!((cenv.sample_rate, cenv.max_block), (96_000.0, 256));

        let out = render(&mut a, 4, 256, 2);
        assert_eq!(
            seen.lock().unwrap().max_frames,
            256,
            "buffers now hold 256 frames"
        );
        assert!(out[0].iter().any(|&x| x != 0.0));

        // The kept processor's latency moved with the rate: the next
        // compile picks it up for PDC.
        assert!(h.latency_changed());
        assert_eq!(h.submit(graph(None)).unwrap().output_latency, 96);
        assert!(!h.latency_changed());

        // A new processor compiled after the reconfigure is prepared at
        // the new rate and size.
        let (fresh, fresh_seen) = Watch::new();
        h.submit(graph(Some(fresh))).unwrap();
        assert_eq!(fresh_seen.lock().unwrap().prepares, vec![(96_000.0, 256)]);
        render(&mut a, 2, 256, 2);
    }
}

#[test]
fn reconfigure_adopts_pending_schedules_first() {
    let (mut h, mut a) = Engine::new(EngineConfig::new(48_000.0, 64));
    let (watch, seen) = Watch::new();
    h.submit(graph(Some(watch))).unwrap();
    // Not yet adopted by any block: reconfigure must adopt it and
    // re-prepare its processor rather than leave it at the old size.
    a.reconfigure(44_100.0, 512);
    assert_eq!(a.generation(), 1);
    assert_eq!(
        seen.lock().unwrap().prepares,
        vec![(48_000.0, 64), (44_100.0, 512)]
    );
    render(&mut a, 2, 512, 2);
    assert_eq!(seen.lock().unwrap().max_frames, 512);
}

#[test]
fn rehook_runs_the_new_hook_once_on_every_worker() {
    let first = Arc::new(Mutex::new(Vec::new()));
    let f = first.clone();
    let mut cfg = EngineConfig::new(48_000.0, 64).with_exec(ExecMode::Parallel { workers: 4 });
    cfg.hooks = ThreadHooks {
        on_worker_start: Arc::new(move |i| f.lock().unwrap().push((i, thread_tag()))),
    };
    let (mut h, mut a) = Engine::new(cfg);
    // Straight after spawn, before the first hooks may even have run.
    let second = Arc::new(Mutex::new(Vec::new()));
    let s = second.clone();
    a.rehook(ThreadHooks {
        on_worker_start: Arc::new(move |i| s.lock().unwrap().push((i, thread_tag()))),
    });
    // rehook returns once every worker ran the hook; the collector thread
    // starts in its own time, and `threads_ready` waits for it too.
    while !a.threads_ready() {
        std::thread::yield_now();
    }
    let mut first = first.lock().unwrap().clone();
    let mut second = second.lock().unwrap().clone();
    first.sort_unstable();
    second.sort_unstable();
    assert_eq!(first.iter().map(|x| x.0).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert_eq!(
        first, second,
        "each worker ran the new hook once, on its own thread"
    );

    // Rehook again later, then run blocks: workers still take work.
    let runs = Arc::new(AtomicUsize::new(0));
    let r = runs.clone();
    a.rehook(ThreadHooks {
        on_worker_start: Arc::new(move |_| {
            r.fetch_add(1, Ordering::Relaxed);
        }),
    });
    assert_eq!(runs.load(Ordering::Relaxed), 3);
    let fan = Fan::new(8, 100);
    let threads = fan.threads.clone();
    let mut g = GraphDesc::new();
    g.add(NodeId(1), 0, 2, fan).set_output(NodeId(1));
    h.submit(g).unwrap();
    // Whether a worker takes a leaf of any one block is the scheduler's
    // call (a loaded machine's audio thread can finish all eight first):
    // render until one has, or the workers are plainly not helping.
    let mut tags = HashSet::new();
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while tags.len() < 2 && std::time::Instant::now() < give_up {
        render(&mut a, 1, 64, 2);
        tags.extend(threads.iter().map(|t| t.load(Ordering::Relaxed)));
    }
    assert!(tags.len() > 1, "workers help after a rehook");
}
