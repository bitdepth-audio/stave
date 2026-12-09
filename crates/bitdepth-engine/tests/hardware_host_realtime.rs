//! The threads that render on a real device off macOS are realtime, or
//! say why not:
//! `cargo test -p bitdepth-engine --test it hardware_host_realtime:: -- --ignored --nocapture`.
//! Plays silence on the default output.
//!
//! Each render thread (the stream's callback thread, index 0, and every
//! engine worker) reports what the device layer recorded for it and what
//! the system says about it, read on that thread while it renders. On
//! Windows every one must be in MMCSS; on Linux, where a session may
//! refuse `SCHED_FIFO`, the report must match the system's answer.

#![cfg(all(any(windows, target_os = "linux"), feature = "coreaudio"))]

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitdepth_coreaudio::{
    current_worker_status, default_device, Driver, Error, StreamConfig, WorkerStatus,
};
use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, ProcessContext, Processor,
};

/// Large enough that a sound server behind ALSA keeps up.
const BUFFER: u32 = 1024;

/// The callback thread (worker 0) and the workers the engine spawns.
const THREADS: usize = 4;

/// `GetThreadPriority` of the calling thread: 0 is normal, 15 is
/// `THREAD_PRIORITY_TIME_CRITICAL`, the most a thread can ask for
/// itself. An MMCSS thread's priority is set by the service and reads
/// above normal.
#[cfg(windows)]
fn scheduling() -> i32 {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
    // SAFETY: the pseudo-handle of the calling thread is always valid.
    unsafe { GetThreadPriority(GetCurrentThread()) }
}

/// The calling thread's scheduling policy: 0 is `SCHED_OTHER`, 1 is
/// `SCHED_FIFO`.
#[cfg(target_os = "linux")]
fn scheduling() -> i32 {
    let mut policy = 0;
    let mut param = libc::sched_param { sched_priority: 0 };
    // SAFETY: both out-pointers are live for the call.
    let errno =
        unsafe { libc::pthread_getschedparam(libc::pthread_self(), &mut policy, &mut param) };
    assert_eq!(errno, 0);
    policy
}

/// The system's answer for a thread that was raised (`true`) or was not.
fn consistent(raised: bool, scheduling: i32) -> bool {
    if cfg!(windows) {
        raised == (scheduling > 0)
    } else {
        raised == (scheduling == 1)
    }
}

/// How a thread's recorded status is kept in an atomic.
const UNSEEN: i32 = i32::MIN;
const RAISED: i32 = 0;

fn encode(status: &WorkerStatus) -> i32 {
    assert_eq!(status.join, Err(Error::Unsupported));
    match &status.policy {
        Ok(()) => RAISED,
        Err(Error::ThreadPriority { code, .. }) => (*code).max(1),
        Err(e) => panic!("{e}"),
    }
}

/// What each render thread last reported, by index.
#[derive(Default)]
struct Seen {
    policy: [AtomicI32; THREADS],
    scheduling: [AtomicI32; THREADS],
    /// Reports from threads the device layer recorded nothing for.
    unreported: AtomicU64,
    blocks: AtomicU64,
}

impl Seen {
    /// Record the calling thread.
    fn record(&self) {
        let Some(status) = current_worker_status() else {
            self.unreported.fetch_add(1, Ordering::Relaxed);
            return;
        };
        self.policy[status.index].store(encode(&status), Ordering::Relaxed);
        self.scheduling[status.index].store(scheduling(), Ordering::Relaxed);
    }
}

/// Reports the callback thread, and fans out tasks that report the
/// workers that take them.
struct Probe(Arc<Seen>);

impl Processor for Probe {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let seen = &*self.0;
        seen.record();
        seen.blocks.fetch_add(1, Ordering::Relaxed);
        cx.pool.run(2 * THREADS as u32, &|_| {
            seen.record();
            // Long enough that the other workers wake and take a task.
            let start = Instant::now();
            while start.elapsed() < Duration::from_micros(100) {
                std::hint::spin_loop();
            }
        });
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}

#[test]
#[ignore = "needs audio hardware"]
fn the_callback_thread_and_every_worker_report_their_realtime_priority() {
    let output = default_device(false).unwrap();
    let exec = ExecMode::Parallel { workers: THREADS };
    let (mut h, engine) = Engine::new(EngineConfig::new(48_000.0, BUFFER as usize).with_exec(exec));
    let mut driver = Driver::new(engine).unwrap();
    driver
        .open(StreamConfig {
            input: None,
            output,
            sample_rate: None,
            buffer_frames: BUFFER,
        })
        .unwrap();

    let seen = Arc::new(Seen::default());
    for t in 0..THREADS {
        seen.policy[t].store(UNSEEN, Ordering::Relaxed);
    }
    let mut g = GraphDesc::new();
    g.add(NodeId(2), 0, 2, Probe(seen.clone()))
        .add(NodeId(1), 2, 2, Gain::new(0.0))
        .connect(NodeId(2), NodeId(1))
        .set_output(NodeId(1));
    h.submit(g).unwrap();

    let all_seen = || (0..THREADS).all(|t| seen.policy[t].load(Ordering::Relaxed) != UNSEEN);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !all_seen() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // What is judged is what the threads report once the stream has run
    // a while, not in their first blocks.
    std::thread::sleep(Duration::from_millis(500));
    let stream = driver.stream().unwrap();
    assert!(stream.is_alive() && !stream.panicked());
    let blocks = seen.blocks.load(Ordering::Relaxed);
    assert!(blocks > 10, "{blocks} blocks rendered");
    let unreported = seen.unreported.load(Ordering::Relaxed);
    assert_eq!(
        unreported, 0,
        "{unreported} reports from render threads with no realtime status"
    );

    for t in 0..THREADS {
        let policy = seen.policy[t].load(Ordering::Relaxed);
        let scheduling = seen.scheduling[t].load(Ordering::Relaxed);
        let name = if t == 0 { "callback" } else { "worker" };
        let reported = match policy {
            UNSEEN => "never reported".to_string(),
            RAISED => "raised".to_string(),
            code => format!("refused, error {code}"),
        };
        println!("{name} {t}: {reported}; the system says {scheduling}");
        assert!(policy != UNSEEN, "{name} {t}: {reported}");
        assert!(
            consistent(policy == RAISED, scheduling),
            "{name} {t}: {reported}, but the system says {scheduling}"
        );
        // Windows grants MMCSS to any process; nothing excuses a refusal.
        assert!(
            policy == RAISED || cfg!(target_os = "linux"),
            "{name} {t}: {reported}"
        );
    }
}
