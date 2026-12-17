//! Overload stress: drive the engine past its deadline and measure how it
//! degrades. Each track is a phase-continuous sine that burns a set share
//! of the period in CPU (spinning, as a heavy plug-in does); the load runs
//! through phases (light, overloaded, near the deadline, light again).
//!
//! The run is made twice: with graceful degradation (the default device
//! path) and with smears forbidden (blocks waited for, as before it).
//!
//! - **Simulated device** (default): a thread calls `process_at` on a
//!   period grid, as a device does. A callback's output must be back by
//!   the end of its period; one that is late is a hard dropout (the
//!   device plays zeros for every period it missed). What the device
//!   played is analysed: dropouts, clicks (sample steps above three times
//!   the sine's own steepest), the largest step, frames smeared, the
//!   levels over time and the recovery. `--out DIR` writes both runs as
//!   WAV files to listen to.
//! - **`--realtime`**: the device thread and the workers get the
//!   time-constraint policy, as on a device. On a machine busy with other
//!   work this is closer to the app; note that macOS demotes a realtime
//!   thread that computes past its constraint, which an overload does.
//! - **`--device`**: the same phases on the default CoreAudio output
//!   (very quietly: -60 dBFS), counting the HAL's own overloads.
//!
//! `cargo run --release -p bitdepth-engine --example overload -- --out /tmp/overload`

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitdepth_engine::degrade::{DegradeStats, Level};
use bitdepth_engine::{
    AudioEngine, Engine, EngineConfig, EngineHandle, ExecMode, Gain, GraphDesc, NodeId,
    ProcessContext, Processor, TransportCommand,
};

const RATE: f64 = 48_000.0;
const HZ: f64 = 220.0;

/// (name, seconds, each track's burn as a share of the period)
const PHASES: [(&str, f64, f64); 5] = [
    ("light", 2.0, 0.05),
    ("busy", 2.0, 0.33),
    ("overloaded", 3.0, 0.6),
    ("near deadline", 2.0, 0.25),
    ("light again", 3.0, 0.05),
];

struct Args {
    frames: usize,
    workers: usize,
    tracks: usize,
    device: bool,
    realtime: bool,
    out: Option<std::path::PathBuf>,
}

fn args() -> Args {
    let mut a = Args {
        frames: 128,
        workers: 4,
        tracks: 8,
        device: false,
        realtime: false,
        out: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| panic!("{k} needs a value"));
        match k.as_str() {
            "--frames" => a.frames = v().parse().expect("--frames: number"),
            "--workers" => a.workers = v().parse().expect("--workers: number"),
            "--tracks" => a.tracks = v().parse().expect("--tracks: number"),
            "--out" => a.out = Some(v().into()),
            "--device" => a.device = true,
            "--realtime" => a.realtime = true,
            _ => panic!("unknown argument {k}"),
        }
    }
    a
}

struct Track {
    phase: f64,
    amp: f32,
    burn: Arc<AtomicU64>,
    told: Arc<AtomicU8>,
}

impl Processor for Track {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn degrade(&mut self, level: Level) {
        self.told.store(level as u8, Ordering::Relaxed);
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let burn = Duration::from_nanos(self.burn.load(Ordering::Relaxed));
        let start = Instant::now();
        while start.elapsed() < burn {
            std::hint::spin_loop();
        }
        for i in 0..cx.frames {
            let v = self.amp * (self.phase * std::f64::consts::TAU).sin() as f32;
            self.phase = (self.phase + HZ / RATE).fract();
            for out in cx.outputs.iter_mut() {
                out[i] = v;
            }
        }
    }
}

struct Built {
    handle: EngineHandle,
    audio: AudioEngine,
    burn: Arc<AtomicU64>,
}

fn build(a: &Args, amp: f32) -> Built {
    let exec = if a.workers > 1 {
        ExecMode::Parallel { workers: a.workers }
    } else {
        ExecMode::Serial
    };
    let mut cfg = EngineConfig::new(RATE, a.frames).with_exec(exec);
    if a.realtime {
        // Realtime workers, as the device layer makes them.
        let frames = a.frames as u32;
        cfg.hooks = bitdepth_engine::ThreadHooks {
            on_worker_start: Arc::new(move |_| realtime(frames)),
        };
    }
    let (mut handle, audio) = Engine::new(cfg);
    let burn = Arc::new(AtomicU64::new(0));
    let told = Arc::new(AtomicU8::new(0));
    let mut g = GraphDesc::new();
    for t in 0..a.tracks as u64 {
        g.add(
            NodeId(10 + t),
            0,
            2,
            Track {
                phase: 0.0,
                amp: amp / a.tracks as f32,
                burn: burn.clone(),
                told: told.clone(),
            },
        )
        .connect(NodeId(10 + t), NodeId(1));
    }
    g.add(NodeId(1), 2, 2, Gain::new(1.0)).set_output(NodeId(1));
    handle.submit(g).unwrap();
    handle.transport(TransportCommand::Play);
    Built {
        handle,
        audio,
        burn,
    }
}

/// The calling thread's realtime policy for `frames`-frame periods.
fn realtime(frames: u32) {
    #[cfg(feature = "coreaudio")]
    if let Err(e) = bitdepth_coreaudio::set_realtime_policy(frames, RATE) {
        eprintln!("no realtime policy: {e}");
    }
    #[cfg(not(feature = "coreaudio"))]
    let _ = frames;
}

fn burn_ns(share: f64, frames: usize) -> u64 {
    (share * frames as f64 / RATE * 1e9) as u64
}

/// What one run of the phases did.
struct Run {
    label: &'static str,
    played: Vec<f32>,
    dropouts: u64,
    dropout_frames: u64,
    slowest: f64,
    levels: Vec<(f64, Level)>,
    stats: DegradeStats,
    song_frames: u64,
    /// Callbacks the host woke more than a tenth of a period late.
    host_late: u64,
    /// Dropouts in callbacks the host woke late.
    host_dropouts: u64,
    /// Per phase: periods dropped, frames smeared, blocks rendered ahead.
    phases: [(u64, u64, u64); PHASES.len()],
}

/// Call the engine on a period grid; a callback back after its period's
/// end is a dropout for every period it covered.
fn simulate(a: &Args, graceful: bool) -> Run {
    let mut b = build(a, 0.8);
    b.handle.set_smear_allowed(graceful);
    let frames = a.frames;
    if a.realtime {
        realtime(frames as u32);
    }
    let period = frames as f64 / RATE;
    let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
    // Warm up: adopt the graph.
    for k in 0..8 {
        b.audio
            .process_at(&[], &mut [&mut l[..], &mut r[..]], frames, k);
    }
    let total: f64 = PHASES.iter().map(|p| p.1).sum();
    let cycles = (total / period) as u64;
    let mut played = Vec::with_capacity(cycles as usize * frames);
    let (mut dropouts, mut dropout_frames, mut slowest) = (0, 0, 0.0f64);
    let mut levels = vec![(0.0, Level::Normal)];
    let mut phases = [(0, 0, 0); PHASES.len()];
    let mut host_late = 0u64;
    let mut host_dropouts = 0u64;
    let mut on_time = true;
    let t0 = Instant::now();
    let at = |k: u64| t0 + Duration::from_secs_f64(k as f64 * period);
    let mut k = 0u64;
    while k < cycles {
        let t = k as f64 * period;
        let mut end = 0.0;
        let phase = PHASES
            .iter()
            .position(|p| {
                end += p.1;
                t < end
            })
            .unwrap_or(PHASES.len() - 1);
        let share = PHASES[phase].2;
        let before = b.handle.degrade();
        b.burn.store(burn_ns(share, frames), Ordering::Relaxed);
        // Spin onto the period's start: a sleeping thread without the
        // realtime policy wakes up to a millisecond late on a busy machine.
        while Instant::now() < at(k) {
            std::hint::spin_loop();
        }
        let start = Instant::now();
        // The host was late waking the device thread (not the engine's doing).
        // Only after an on-time callback: after a late one, starting late
        // is the engine's own doing.
        let woke_late = (start - at(k)).as_secs_f64() / period;
        let host_was_late = on_time && woke_late > 0.1;
        host_late += u64::from(host_was_late);
        b.audio
            .process_at(&[], &mut [&mut l[..], &mut r[..]], frames, k);
        let done = Instant::now();
        slowest = slowest.max((done - start).as_secs_f64() / period);
        let after = b.handle.degrade();
        phases[phase].1 += after.smeared_frames - before.smeared_frames;
        phases[phase].2 += after.rendered_ahead - before.rendered_ahead;
        let level = after.level;
        if levels.last().map(|x| x.1) != Some(level) {
            levels.push((t, level));
        }
        // The device needed this block by the end of period k.
        let late = (done - t0).as_secs_f64() / period - (k + 1) as f64;
        on_time = late <= 0.0;
        if on_time {
            played.extend_from_slice(&l);
            k += 1;
        } else {
            // Every period whose end passed before the block was back:
            // the device played zeros for each.
            let missed = (late.floor() as u64 + 1).min(cycles - k);
            dropouts += missed;
            phases[phase].0 += missed;
            if host_was_late {
                host_dropouts += missed;
            }
            dropout_frames += missed * frames as u64;
            played.extend(std::iter::repeat_n(0.0, missed as usize * frames));
            k += missed;
        }
    }
    b.burn.store(0, Ordering::Relaxed);
    Run {
        label: if graceful {
            "graceful"
        } else {
            "before (smears off)"
        },
        played,
        dropouts,
        dropout_frames,
        slowest,
        levels,
        stats: b.handle.degrade(),
        song_frames: b.handle.position(),
        host_late,
        host_dropouts,
        phases,
    }
}

fn report(a: &Args, r: &Run) {
    let clean = 0.8 * (std::f64::consts::TAU * HZ / RATE) as f32;
    let steps: Vec<f32> = r.played.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let clicks = steps.iter().filter(|&&s| s > 3.0 * clean).count();
    let max_step = steps.iter().fold(0.0f32, |m, &s| m.max(s));
    let wall = r.played.len() as f64 / RATE;
    let s = &r.stats;
    println!("== {} ==", r.label);
    println!(
        "  hard dropouts {} periods ({:.1} ms of zeros), clicks {} (steps > 3x the sine's own {:.4}), largest step {:.4} ({:.1}x)",
        r.dropouts,
        r.dropout_frames as f64 / RATE * 1e3,
        clicks,
        clean,
        max_step,
        max_step / clean
    );
    println!(
        "  device thread woken late (host scheduling, not the engine) {} times, {} of the dropouts in those",
        r.host_late, r.host_dropouts
    );
    println!(
        "  slowest callback {:.2} periods; smeared {} callbacks ({:.0} ms), {} blocks missed and played late, {} overruns",
        r.slowest,
        s.smeared_callbacks,
        s.smeared_frames as f64 / RATE * 1e3,
        s.misses,
        s.overruns
    );
    println!(
        "  song time {:.2} s over {:.2} s of wall time ({:.0}%: the song waits during smears)",
        r.song_frames as f64 / RATE,
        wall,
        100.0 * r.song_frames as f64 / RATE / wall
    );
    let at: Vec<String> = Level::ALL
        .iter()
        .map(|l| {
            format!(
                "{} {:.2}s",
                l.name(),
                s.frames_at[*l as usize] as f64 / RATE
            )
        })
        .collect();
    println!(
        "  time at level: {}; {} steps up, {} down",
        at.join(", "),
        s.level_ups,
        s.level_downs
    );
    for (p, (dropped, smeared, ahead)) in PHASES.iter().zip(r.phases) {
        println!(
            "    {:<14} {:>2.0} s at {:.2}/track: dropouts {:>4} periods, smeared {:>5.0} ms, {:>4} blocks rendered ahead",
            p.0,
            p.1,
            p.2,
            dropped,
            smeared as f64 / RATE * 1e3,
            ahead
        );
    }
    let timeline: Vec<String> = r
        .levels
        .iter()
        .map(|(t, l)| format!("{t:.2}s {}", l.name()))
        .collect();
    println!("  levels: {}", timeline.join(" -> "));
    let heavy_end: f64 = PHASES[..4].iter().map(|p| p.1).sum();
    if let Some((t, _)) = r
        .levels
        .iter()
        .find(|(t, l)| *t >= heavy_end && *l == Level::Normal)
    {
        println!(
            "  back to normal {:.2} s after the load fell",
            t - heavy_end
        );
    }
    if let Some(dir) = &a.out {
        std::fs::create_dir_all(dir).unwrap();
        let name = if r.label.starts_with("graceful") {
            "graceful.wav"
        } else {
            "before.wav"
        };
        let mut f = std::fs::File::create(dir.join(name)).unwrap();
        stave_wav::write(
            &mut f,
            RATE as u32,
            stave_wav::Sample::F32,
            &[&r.played[..], &r.played[..]],
        )
        .unwrap();
        println!("  wrote {}", dir.join(name).display());
    }
}

#[cfg(feature = "coreaudio")]
fn on_device(a: &Args, graceful: bool) {
    use bitdepth_coreaudio::{default_device, Driver, StreamConfig};
    let b = build(a, 0.0008);
    b.handle.set_smear_allowed(graceful);
    let mut driver = Driver::new(b.audio).expect("driver");
    driver
        .open(StreamConfig {
            input: None,
            output: default_device(false).expect("an output device"),
            sample_rate: None,
            buffer_frames: a.frames as u32,
        })
        .expect("open the output");
    std::thread::sleep(Duration::from_millis(500));
    let frames = driver
        .stream()
        .map_or(a.frames as u32, |s| s.buffer_frames()) as usize;
    let rate = driver.stream().map_or(RATE, |s| s.sample_rate());
    println!(
        "== on the device, {} ({frames} frames at {rate} Hz) ==",
        if graceful {
            "graceful"
        } else {
            "before (smears off)"
        }
    );
    for (name, seconds, share) in PHASES {
        let over0 = driver.stream().map_or(0, |s| s.overloads());
        let d0 = b.handle.degrade();
        b.burn.store(
            (share * frames as f64 / rate * 1e9) as u64,
            Ordering::Relaxed,
        );
        std::thread::sleep(Duration::from_secs_f64(seconds));
        let d = b.handle.degrade();
        let overloads = driver.stream().map_or(0, |s| s.overloads()) - over0;
        println!(
            "  {name:<14} HAL overloads {overloads:>4}  missed {:>4}  smeared {:>6.0} ms  overruns {:>4}  level now {}",
            d.misses - d0.misses,
            (d.smeared_frames - d0.smeared_frames) as f64 / rate * 1e3,
            d.overruns - d0.overruns,
            d.level.name()
        );
    }
    b.burn.store(0, Ordering::Relaxed);
}

fn main() {
    let a = args();
    let work: f64 = PHASES[2].2 * a.tracks as f64;
    println!(
        "{} tracks, {} workers, {} frames at {RATE} Hz; overloaded phase: {work:.1} periods of work a block",
        a.tracks, a.workers, a.frames
    );
    if a.device {
        #[cfg(feature = "coreaudio")]
        {
            on_device(&a, true);
            on_device(&a, false);
        }
        return;
    }
    for graceful in [true, false] {
        let r = simulate(&a, graceful);
        report(&a, &r);
    }
}
