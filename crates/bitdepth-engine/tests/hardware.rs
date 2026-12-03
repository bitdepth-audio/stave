//! The engine on real devices through `bitdepth_coreaudio::Driver`:
//! `cargo test -p bitdepth-engine --test hardware -- --ignored`.
//! Plays silence; restores the output device's rate when done.

#![cfg(all(target_os = "macos", feature = "coreaudio"))]

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bitdepth_coreaudio::{
    current_worker_status, default_device, devices, Driver, DriverStatus, StreamConfig,
};
use bitdepth_engine::{
    Engine, EngineConfig, EngineHandle, ExecMode, Gain, GraphDesc, NodeId, ProcessContext,
    Processor, WaitStrategy,
};

/// Counts blocks, remembers the rate it was prepared at, and fans out
/// pool tasks that record whether the worker running them is joined to
/// the current stream's workgroup.
struct Probe {
    blocks: Arc<AtomicU64>,
    rate: Arc<AtomicU32>,
    joined: Arc<AtomicU64>,
    unjoined: Arc<AtomicU64>,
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
        let (joined, unjoined) = (&self.joined, &self.unjoined);
        cx.pool.run(4, &|_| {
            let start = std::time::Instant::now();
            // The IO thread has no worker status; pool workers do.
            if let Some(st) = current_worker_status() {
                let counter = if st.join.is_ok() { joined } else { unjoined };
                counter.fetch_add(1, Ordering::Relaxed);
            }
            while start.elapsed() < Duration::from_micros(50) {
                std::hint::spin_loop();
            }
        });
        for out in cx.outputs.iter_mut() {
            out[..cx.frames].fill(0.0);
        }
    }
}

struct Counters {
    blocks: Arc<AtomicU64>,
    rate: Arc<AtomicU32>,
    joined: Arc<AtomicU64>,
    unjoined: Arc<AtomicU64>,
}

fn submit(h: &mut EngineHandle) -> Counters {
    let c = Counters {
        blocks: Arc::default(),
        rate: Arc::default(),
        joined: Arc::default(),
        unjoined: Arc::default(),
    };
    let probe = Probe {
        blocks: c.blocks.clone(),
        rate: c.rate.clone(),
        joined: c.joined.clone(),
        unjoined: c.unjoined.clone(),
    };
    let mut g = GraphDesc::new();
    g.add(NodeId(2), 0, 2, probe)
        .add(NodeId(1), 2, 2, Gain::new(0.0))
        .connect(NodeId(2), NodeId(1))
        .set_output(NodeId(1));
    h.submit(g).unwrap();
    c
}

/// Run for a moment and check the engine rendered at `rate` with its
/// workers joined to the running stream's workgroup.
fn check_running(c: &Counters, rate: u32, what: &str) {
    let (b0, j0, u0) = (
        c.blocks.load(Ordering::Relaxed),
        c.joined.load(Ordering::Relaxed),
        c.unjoined.load(Ordering::Relaxed),
    );
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        c.blocks.load(Ordering::Relaxed) > b0 + 20,
        "{what}: engine not rendering"
    );
    assert_eq!(
        c.rate.load(Ordering::Relaxed),
        rate,
        "{what}: processor not re-prepared"
    );
    assert!(
        c.joined.load(Ordering::Relaxed) > j0,
        "{what}: no task ran on a joined worker"
    );
    assert_eq!(
        c.unjoined.load(Ordering::Relaxed),
        u0,
        "{what}: a worker failed to join"
    );
}

#[test]
#[ignore = "needs audio hardware"]
fn driver_switches_devices_and_rates() {
    let output = default_device(false).unwrap();
    let input = default_device(true).unwrap();
    let info = devices()
        .unwrap()
        .into_iter()
        .find(|d| d.id == output)
        .unwrap();
    let supports = |r: f64| {
        info.sample_rates
            .iter()
            .any(|&(lo, hi)| r >= lo - 0.5 && r <= hi + 0.5)
    };
    assert!(
        supports(44_100.0) && supports(48_000.0),
        "output needs 44.1 and 48 kHz"
    );
    let original = info.nominal_sample_rate;

    let exec = ExecMode::Parallel {
        workers: 3,
        wait: WaitStrategy::HYBRID,
    };
    let (mut h, engine) = Engine::new(EngineConfig::new(48_000.0, 128).with_exec(exec));
    let mut driver = Driver::new(engine).unwrap();

    // Built-in output alone at 44.1 kHz.
    let direct = StreamConfig {
        input: None,
        output,
        sample_rate: Some(44_100.0),
        buffer_frames: 128,
    };
    driver.open(direct).unwrap();
    assert!(!driver.stream().unwrap().is_aggregate());
    assert_eq!(h.compile_env().sample_rate, 44_100.0);
    let c = submit(&mut h);
    check_running(&c, 44_100, "direct 44.1k");

    // Input + output through a private aggregate at 48 kHz: the running
    // schedule's processor is re-prepared, workers rejoin.
    let duplex = StreamConfig {
        input: Some(input),
        output,
        sample_rate: Some(48_000.0),
        buffer_frames: 128,
    };
    if input != output {
        driver.switch(duplex).unwrap();
        assert!(driver.stream().unwrap().is_aggregate());
        assert_eq!(driver.status(), &DriverStatus::Running(duplex));
        assert_eq!(h.compile_env().sample_rate, 48_000.0);
        check_running(&c, 48_000, "aggregate 48k");
    }

    // Back to the built-in output at 44.1 kHz, then alone at 48 kHz.
    driver.switch(direct).unwrap();
    check_running(&c, 44_100, "direct 44.1k again");
    let direct48 = StreamConfig {
        sample_rate: Some(48_000.0),
        ..direct
    };
    driver.switch(direct48).unwrap();
    check_running(&c, 48_000, "direct 48k");
    let events = driver.poll_events();
    assert_eq!(
        driver.status(),
        &DriverStatus::Running(direct48),
        "events {events:?}"
    );

    // Closing puts the device back at the rate it had before the test.
    drop(driver.into_engine());
    std::thread::sleep(Duration::from_millis(200));
    let now = devices()
        .unwrap()
        .into_iter()
        .find(|d| d.id == output)
        .unwrap()
        .nominal_sample_rate;
    assert!(
        (now - original).abs() < 0.5,
        "rate left at {now}, was {original}"
    );
}
