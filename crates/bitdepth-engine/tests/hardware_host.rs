//! The engine on a real device off macOS (WASAPI, ALSA) through
//! `bitdepth_coreaudio::Driver`:
//! `cargo test -p bitdepth-engine --test it hardware_host:: -- --ignored --nocapture`.
//! Plays silence on the default output.

#![cfg(all(any(windows, target_os = "linux"), feature = "coreaudio"))]

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitdepth_coreaudio::{default_device, Driver, DriverStatus, StreamConfig};
use bitdepth_engine::{
    Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, ProcessContext, Processor,
};

/// Large enough that a sound server behind ALSA keeps up.
const BUFFER: u32 = 1024;

/// Counts the blocks and frames it renders and remembers the rate it was
/// prepared at.
#[derive(Clone, Default)]
struct Probe {
    blocks: Arc<AtomicU64>,
    frames: Arc<AtomicU64>,
    largest: Arc<AtomicU32>,
    rate: Arc<AtomicU32>,
}

impl Processor for Probe {
    fn prepare(&mut self, sample_rate: f64, _: usize) {
        self.rate.store(sample_rate as u32, Ordering::Relaxed);
    }
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        self.blocks.fetch_add(1, Ordering::Relaxed);
        self.frames.fetch_add(cx.frames as u64, Ordering::Relaxed);
        self.largest.fetch_max(cx.frames as u32, Ordering::Relaxed);
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}

#[test]
#[ignore = "needs audio hardware"]
fn driver_runs_the_engine_at_the_device_rate_and_hands_it_back() {
    let output = default_device(false).unwrap();
    let exec = ExecMode::Parallel { workers: 3 };
    let (mut h, engine) = Engine::new(EngineConfig::new(44_100.0, 128).with_exec(exec));
    let mut driver = Driver::new(engine).unwrap();
    let config = StreamConfig {
        input: None,
        output,
        sample_rate: None,
        buffer_frames: BUFFER,
    };
    driver.open(config).unwrap();
    let rate = driver.stream().unwrap().sample_rate();
    assert_eq!(
        driver.status(),
        &DriverStatus::Running(StreamConfig {
            sample_rate: Some(rate),
            ..config
        })
    );
    // The driver prepared the engine for the device, not for its defaults.
    assert_eq!(h.compile_env().sample_rate, rate);

    let probe = Probe::default();
    let mut g = GraphDesc::new();
    g.add(NodeId(2), 0, 2, probe.clone())
        .add(NodeId(1), 2, 2, Gain::new(0.0))
        .connect(NodeId(2), NodeId(1))
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    assert_eq!(probe.rate.load(Ordering::Relaxed), rate as u32);

    // Past the stream's start, the engine renders the device's frames:
    // one second of them per second.
    std::thread::sleep(Duration::from_millis(500));
    h.reset_stats();
    let stream = driver.stream().unwrap();
    // A sound server may hold the first blocks back (PulseAudio behind
    // ALSA took about a second): time the rate once blocks are arriving.
    let arriving = Instant::now() + Duration::from_secs(10);
    let first = stream.cycles();
    while stream.cycles() < first + 8 {
        assert!(Instant::now() < arriving, "the device delivered no blocks");
        std::thread::sleep(Duration::from_millis(10));
    }
    let (began, frames0, cycles0) = (
        Instant::now(),
        probe.frames.load(Ordering::Relaxed),
        stream.cycles(),
    );
    std::thread::sleep(Duration::from_secs(2));
    let seconds = began.elapsed().as_secs_f64();
    let frames = probe.frames.load(Ordering::Relaxed) - frames0;
    let cycles = stream.cycles() - cycles0;
    let (overloads, latency, load) = (stream.overloads(), stream.latency(), h.stats());
    let largest = probe.largest.load(Ordering::Relaxed);
    println!(
        "device {rate} Hz, buffer {BUFFER}: {frames} frames in {seconds:.3} s = {:.0} frames/s; \
         {cycles} cycles, largest block {largest}, overloads {overloads}, \
         output latency {} frames ({:.1} ms), load mean {:.4} max {:.4}, late blocks {}/{}",
        frames as f64 / seconds,
        latency.output.total_frames(),
        latency.output.millis(rate),
        load.mean,
        load.max,
        load.xruns,
        load.blocks,
    );
    let per_second = frames as f64 / seconds;
    assert!(
        (per_second - rate).abs() < 0.05 * rate,
        "rendered {per_second:.0} frames/s on a {rate} Hz device"
    );
    assert!(
        cycles > 0 && largest <= BUFFER,
        "{cycles} cycles, largest block {largest}"
    );
    assert!(stream.is_alive() && !stream.panicked());
    assert_eq!(driver.poll_events(), []);

    // Closing brings the engine home; it opens again and renders again.
    driver.close();
    assert_eq!(driver.status(), &DriverStatus::Stopped);
    assert!(driver.stream().is_none());
    let stopped = probe.blocks.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        probe.blocks.load(Ordering::Relaxed),
        stopped,
        "rendering after close"
    );
    driver.open(config).unwrap();
    // As at the first open: a sound server may hold the first blocks back.
    let reopened = Instant::now() + Duration::from_secs(10);
    while probe.blocks.load(Ordering::Relaxed) <= stopped + 10 {
        assert!(Instant::now() < reopened, "not rendering after reopen");
        std::thread::sleep(Duration::from_millis(10));
    }
}
