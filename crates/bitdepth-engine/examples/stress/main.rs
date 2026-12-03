//! Real-device stress test: N armed tracks record the live input at once
//! (each through its own record tap → strip "plugin" → meter → master), with
//! M playback tracks mixed in, on the CoreAudio device at a chosen buffer
//! size. Reports deadline utilisation, CoreAudio overloads, record ring
//! drops and the integrity of every recorded file. The device runs through
//! `bitdepth_coreaudio::Driver`, as in the app.
//!
//! Run via `scripts/bitdepth-stress.sh`, or directly:
//! `cargo run --release -p bitdepth-engine --example stress -- --tracks 100 --frames 64`

mod plugin;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitdepth_coreaudio::{default_device, Driver, DriverStatus, StreamConfig};
use bitdepth_engine::{
    ring, AudioEngine, ClipPlayer, DiskWriter, Engine, EngineConfig, ExecMode, Gain, GraphDesc,
    MeterTap, NodeId, PeakMeter, RecordStats, RecordTap, TakeFile, TransportCommand, WaitStrategy,
};

use plugin::Strip;

struct Args {
    tracks: usize,
    play: usize,
    frames: u32,
    seconds: f64,
    stages: usize,
    mode: String,
    workers: usize,
    out: std::path::PathBuf,
    monitor: f32,
}

fn args() -> Result<Args, String> {
    let mut a = Args {
        tracks: 100,
        play: 0,
        frames: 64,
        seconds: 20.0,
        stages: 4,
        mode: "spin-yield".into(),
        workers: 4,
        out: std::env::temp_dir().join("bitdepth-stress"),
        monitor: 0.0,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().ok_or(format!("{k} needs a value"));
        match k.as_str() {
            "--tracks" => a.tracks = v()?.parse().map_err(|_| "--tracks: number")?,
            "--play" => a.play = v()?.parse().map_err(|_| "--play: number")?,
            "--frames" => a.frames = v()?.parse().map_err(|_| "--frames: number")?,
            "--seconds" => a.seconds = v()?.parse().map_err(|_| "--seconds: number")?,
            "--stages" => a.stages = v()?.parse().map_err(|_| "--stages: number")?,
            "--mode" => a.mode = v()?,
            "--workers" => a.workers = v()?.parse().map_err(|_| "--workers: number")?,
            "--out" => a.out = v()?.into(),
            "--monitor" => a.monitor = v()?.parse().map_err(|_| "--monitor: gain")?,
            "-h" | "--help" => {
                println!("stress [--tracks 100] [--play 0] [--frames 64] [--seconds 20] [--stages 4] [--mode serial|spin|spin-yield|hybrid|park] [--workers 4] [--out DIR] [--monitor 0.0]");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(a)
}

fn exec(a: &Args) -> Result<ExecMode, String> {
    let wait = match a.mode.as_str() {
        "serial" => return Ok(ExecMode::Serial),
        "spin" => WaitStrategy::Spin,
        "spin-yield" => WaitStrategy::SpinYield,
        "hybrid" => WaitStrategy::HYBRID,
        "park" => WaitStrategy::Park,
        m => return Err(format!("unknown --mode {m}")),
    };
    Ok(ExecMode::Parallel {
        workers: a.workers.max(1),
        wait,
    })
}

/// The session: input → per track (record → strip → meter) → master → out,
/// plus `play` clip tracks (clip → strip → meter) into the same master.
fn session(a: &Args, rate: f64, files: &mut Vec<TakeFile>, stats: &Arc<RecordStats>) -> GraphDesc {
    let mut g = GraphDesc::new();
    let (input, master) = (NodeId(1), NodeId(2));
    g.add(input, 1, 1, Gain::new(1.0))
        .set_input(input)
        .set_live(input, true);
    g.add(master, 2, 2, Gain::new(a.monitor)).set_output(master);
    let capacity = (rate as usize) * 2; // two seconds of slack per track
    for t in 0..a.tracks as u64 {
        let (rec, strip, meter) = (
            NodeId(100 + t * 3),
            NodeId(101 + t * 3),
            NodeId(102 + t * 3),
        );
        let (tx, rx) = ring::ring::<f32>(capacity);
        files.push(TakeFile {
            path: a.out.join(format!("track-{:03}.wav", t + 1)),
            channels: 1,
            ring: rx,
        });
        g.add(rec, 1, 1, RecordTap::new(tx, stats.clone()));
        g.add(strip, 1, 1, Strip::new(a.stages, 1, rate));
        g.add(meter, 1, 1, MeterTap::new(Arc::new(PeakMeter::new())));
        for id in [rec, strip, meter] {
            g.set_live(id, true);
        }
        g.connect(input, rec)
            .connect(rec, strip)
            .connect(strip, meter)
            .connect(meter, master);
    }
    if a.play > 0 {
        // One shared clip of quiet noise, long enough for the whole run.
        let len = ((a.seconds + 5.0) * rate) as usize;
        let mut x = 0x9e37_79b9u32;
        let noise: Vec<f32> = (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.02
            })
            .collect();
        let clip: Arc<[Vec<f32>]> = Arc::from(vec![noise]);
        for t in 0..a.play as u64 {
            let (src, strip, meter) = (
                NodeId(1_000_000 + t * 3),
                NodeId(1_000_001 + t * 3),
                NodeId(1_000_002 + t * 3),
            );
            g.add(src, 0, 1, ClipPlayer::new(clip.clone(), 0));
            g.add(strip, 1, 1, Strip::new(a.stages, 1, rate));
            g.add(meter, 1, 1, MeterTap::new(Arc::new(PeakMeter::new())));
            g.connect(src, strip)
                .connect(strip, meter)
                .connect(meter, master);
        }
    }
    g
}

fn run() -> Result<(), String> {
    let a = args()?;
    let mode = exec(&a)?;

    // The driver reconfigures the engine to the device's actual rate and
    // moves its workers into the device workgroup when it opens.
    let mut cfg = EngineConfig::new(48_000.0, a.frames as usize).with_exec(mode);
    cfg.command_capacity = 64;
    let (mut handle, engine) = Engine::new(cfg);
    let mut driver = Driver::new(engine).map_err(|e| e.to_string())?;
    let input = Some(default_device(true).map_err(|e| e.to_string())?);
    let output = default_device(false).map_err(|e| e.to_string())?;
    driver
        .open(StreamConfig {
            input,
            output,
            sample_rate: None,
            buffer_frames: a.frames,
        })
        .map_err(|e| e.to_string())?;
    let rate = handle.compile_env().sample_rate;

    let stats = Arc::new(RecordStats::default());
    std::fs::create_dir_all(&a.out).map_err(|e| e.to_string())?;
    let mut files = Vec::with_capacity(a.tracks);
    let desc = session(&a, rate, &mut files, &stats);
    let report = handle.submit(desc).map_err(|e| format!("{e:?}"))?;
    let writer = DiskWriter::start(files, rate as u32).map_err(|e| e.to_string())?;
    handle.transport(TransportCommand::Play);

    // Warm up: let the schedule be adopted, then measure.
    std::thread::sleep(Duration::from_millis(500));
    handle.reset_stats();
    let overloads_now = |d: &Driver<AudioEngine>| d.stream().map_or(0, |s| s.overloads());
    let (over0, pushed0, dropped0) = (
        overloads_now(&driver),
        stats.frames.load(Ordering::Relaxed),
        stats.dropped.load(Ordering::Relaxed),
    );
    let start = Instant::now();
    let mut events = Vec::new();
    while start.elapsed().as_secs_f64() < a.seconds {
        std::thread::sleep(Duration::from_millis(50).min(Duration::from_secs_f64(a.seconds)));
        events.extend(driver.poll_events());
        if !matches!(driver.status(), DriverStatus::Running(_)) {
            return Err(format!(
                "device stopped: {:?} after {events:?}",
                driver.status()
            ));
        }
    }
    let wall = start.elapsed().as_secs_f64();
    let u = handle.stats();
    let overloads = overloads_now(&driver) - over0;
    let pushed = stats.frames.load(Ordering::Relaxed) - pushed0;
    let dropped = stats.dropped.load(Ordering::Relaxed) - dropped0;

    drop(driver.into_engine());
    let end = writer.finish()?;
    if let Some(why) = &end.stopped {
        return Err(format!("the take stopped on its own: {why:?}"));
    }
    if let Some((path, e)) = end.unfinished.first() {
        return Err(format!("could not finish {}: {e}", path.display()));
    }
    let files = end.files;

    let expected = (wall * rate) as u64;
    let frames: Vec<u64> = files.iter().map(|f| f.1).collect();
    let (fmin, fmax) = (
        frames.iter().min().copied().unwrap_or(0),
        frames.iter().max().copied().unwrap_or(0),
    );
    let period_us = a.frames as f64 / rate * 1e6;
    let mode_label = if a.mode == "serial" {
        "serial".to_string()
    } else {
        format!("{} x{}", a.mode, a.workers)
    };
    println!(
        "{:>3} rec {:>3} play  {:>3} fr  {:<14} period {:>6.0}us  util mean {:.3} p99 {:.3} p99.9 {:.3} max {:.3}  xruns {:>4}/{:<6} overloads {:>3}  ring drops {}  files {} ({}..{} fr, {:.1}s/track each)  clusters {}",
        a.tracks, a.play, a.frames, mode_label, period_us, u.mean, u.p99, u.p999, u.max, u.xruns, u.blocks, overloads, dropped,
        files.len(), fmin, fmax, fmin as f64 / rate, report.clusters,
    );
    if !events.is_empty() {
        eprintln!("device events during the run: {events:?}");
    }
    if dropped > 0 || pushed == 0 {
        eprintln!("warning: {dropped} samples dropped, {pushed} frames recorded across taps (expected about {})", expected * a.tracks as u64);
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
