//! Real-device CoreAudio stress benchmark for N instances of any installed
//! VST3/CLAP/AU plugin.
//!
//! Each track plays continuous quiet stereo noise through `chain`
//! instances of the chosen plugin into a muted master bus, driving the real
//! CoreAudio output device through `bitdepth_coreaudio::Driver`.
//!
//! Example:
//! `cargo run --release -p bitdepth-daw --example plugin_stress -- --plugin "Archetype Nolly X" --tracks 100 --frames 128`

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bitdepth_coreaudio::{default_device, Driver, DriverStatus, StreamConfig};
use bitdepth_daw::plugins::service_run_loop;
use bitdepth_engine::{
    AudioEngine, Engine, EngineConfig, ExecMode, Gain, GraphDesc, NodeId, ProcessContext,
    Processor, TransportCommand,
};
use bitdepth_plugins::{scan, Format, Insert, InsertControl, Kind, PluginId, PluginInfo};

struct Args {
    plugin: Option<String>,
    bundle: Option<PathBuf>,
    list: bool,
    tracks: usize,
    chain: usize,
    frames: u32,
    seconds: f64,
    mode: String,
    workers: usize,
    gain: f32,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        plugin: None,
        bundle: None,
        list: false,
        tracks: 100,
        chain: 1,
        frames: 128,
        seconds: 10.0,
        mode: "parallel".into(),
        workers: 4,
        gain: 0.0,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{k} needs a value"));
        match k.as_str() {
            "--plugin" => a.plugin = Some(val()?),
            "--bundle" => a.bundle = Some(val()?.into()),
            "--list" => a.list = true,
            "--tracks" => a.tracks = val()?.parse().map_err(|_| "--tracks: number")?,
            "--chain" => a.chain = val()?.parse().map_err(|_| "--chain: number")?,
            "--frames" => a.frames = val()?.parse().map_err(|_| "--frames: number")?,
            "--seconds" => a.seconds = val()?.parse().map_err(|_| "--seconds: number")?,
            "--mode" => a.mode = val()?,
            "--workers" => a.workers = val()?.parse().map_err(|_| "--workers: number")?,
            "--gain" => a.gain = val()?.parse().map_err(|_| "--gain: float")?,
            "-h" | "--help" => {
                println!(
                    "plugin_stress [--plugin NAME | --bundle PATH | --list] [--tracks 100] [--chain 1] \
                     [--frames 128] [--seconds 10] [--mode parallel|serial] [--workers 4] [--gain 0.0]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(a)
}

fn exec_mode(a: &Args) -> Result<ExecMode, String> {
    match a.mode.as_str() {
        "serial" => Ok(ExecMode::Serial),
        "parallel" => Ok(ExecMode::Parallel {
            workers: a.workers.max(1),
        }),
        m => Err(format!("unknown --mode {m}")),
    }
}

fn resolve_plugin(a: &Args) -> Result<PluginInfo, String> {
    if let Some(path) = &a.bundle {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Plugin")
            .to_string();
        return Ok(PluginInfo {
            id: PluginId::Bundle(path.clone()),
            name,
            vendor: String::new(),
            format: Format::Vst3,
            kind: Kind::Effect,
        });
    }
    let catalog = scan();
    if a.list {
        for p in &catalog {
            println!("{:?}\t{}\t({})", p.format, p.name, p.vendor);
        }
        std::process::exit(0);
    }
    let query = a
        .plugin
        .as_deref()
        .ok_or("pass --plugin NAME, --bundle PATH, or --list")?
        .to_lowercase();
    let mut matches: Vec<PluginInfo> = catalog
        .into_iter()
        .filter(|p| p.name.to_lowercase().contains(&query))
        .collect();
    // Prefer exact match, then VST3.
    matches.sort_by_key(|p| {
        (
            p.name.to_lowercase() != query,
            !matches!(p.format, Format::Vst3),
            p.name.len(),
        )
    });
    matches
        .into_iter()
        .next()
        .ok_or_else(|| format!("no installed plugin matched {query:?} (try --list)"))
}

/// Quiet white noise (xorshift), a fresh sample per frame and channel:
/// the signal each track feeds its plugin chain.
struct Noise(u32);

impl Default for Noise {
    fn default() -> Self {
        Noise(0x9e37_79b9)
    }
}

impl Processor for Noise {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            for out in cx.outputs.iter_mut() {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 17;
                self.0 ^= self.0 << 5;
                out[i] = (self.0 as f32 / u32::MAX as f32 - 0.5) * 0.02;
            }
        }
    }
}

fn run() -> Result<(), String> {
    let a = parse_args()?;
    let info = resolve_plugin(&a)?;
    let mode = exec_mode(&a)?;
    let total = a.tracks * a.chain;
    if total == 0 {
        return Err("tracks * chain must be >= 1".into());
    }

    let mut cfg = EngineConfig::new(48_000.0, a.frames as usize).with_exec(mode);
    cfg.command_capacity = 64;
    let (mut handle, engine) = Engine::new(cfg);
    let mut driver = Driver::new(engine).map_err(|e| e.to_string())?;
    let output = default_device(false).map_err(|e| e.to_string())?;
    driver
        .open(StreamConfig {
            input: None,
            output,
            sample_rate: None,
            buffer_frames: a.frames,
        })
        .map_err(|e| e.to_string())?;
    let rate = handle.compile_env().sample_rate;

    let t_load = Instant::now();
    let mut g = GraphDesc::new();
    let master = NodeId(1);
    g.add(master, 2, 2, Gain::new(a.gain)).set_output(master);

    let mut controls: Vec<InsertControl> = Vec::with_capacity(total);
    let mut next_id = 100u64;
    for _ in 0..a.tracks {
        let src = NodeId(next_id);
        next_id += 1;
        g.add(src, 0, 2, Noise::default());
        let mut prev = src;
        for _ in 0..a.chain {
            let (proc, ctrl) = Insert::open(&info, rate, a.frames as usize)?;
            let node = NodeId(next_id);
            next_id += 1;
            g.add(node, 2, 2, proc);
            g.connect(prev, node);
            prev = node;
            controls.push(ctrl);
        }
        g.connect(prev, master);
    }
    let load_s = t_load.elapsed().as_secs_f64();

    let report = handle.submit(g).map_err(|e| format!("{e:?}"))?;
    handle.transport(TransportCommand::Play);

    // Warm up and service CFRunLoop so plugins finish any async init.
    for _ in 0..10 {
        service_run_loop(Duration::from_millis(50));
        for c in &mut controls {
            c.poll();
        }
    }
    handle.reset_stats();

    let overloads_now = |d: &Driver<AudioEngine>| d.stream().map_or(0, |s| s.overloads());
    let over0 = overloads_now(&driver);
    let start = Instant::now();
    let mut events = Vec::new();
    while start.elapsed().as_secs_f64() < a.seconds {
        service_run_loop(Duration::from_millis(50).min(Duration::from_secs_f64(a.seconds)));
        for c in &mut controls {
            c.poll();
        }
        events.extend(driver.poll_events());
        if !matches!(driver.status(), DriverStatus::Running(_)) {
            return Err(format!(
                "device stopped: {:?} after {events:?}",
                driver.status()
            ));
        }
    }

    let u = handle.stats();
    let overloads = overloads_now(&driver) - over0;
    drop(driver);
    drop(controls);

    let period_us = a.frames as f64 / rate * 1e6;
    let mode_label = if a.mode == "serial" {
        "serial".to_string()
    } else {
        format!("{} x{}", a.mode, a.workers)
    };
    println!(
        "{} ({:?})  {}x{}={} inst  {} fr @ {:.0} Hz  {:<14} period {:>6.0}us  \
         util mean {:.3} p99 {:.3} p99.9 {:.3} max {:.3}  xruns {:>4}/{:<6} overloads {:>3}  clusters {}  load {:.2}s",
        info.name, info.format, a.tracks, a.chain, total, a.frames, rate, mode_label, period_us,
        u.mean, u.p99, u.p99.max(u.p999), u.max, u.xruns, u.blocks, overloads, report.clusters, load_s
    );
    if !events.is_empty() {
        eprintln!("device events: {events:?}");
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
