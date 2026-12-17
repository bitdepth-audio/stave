//! Graceful degradation on the device path (`process_at`): a block the
//! workers miss is smeared over and played late, in order; a serial
//! callback that ran long is followed by a smear; processors are told the
//! level; nothing allocates; and with smears forbidden (a take
//! recording) blocks are waited for as before.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use assert_no_alloc::assert_no_alloc;
use bitdepth_engine::degrade::{max_step, Level};
use bitdepth_engine::{
    AudioEngine, Engine, EngineConfig, EngineHandle, ExecMode, Gain, GraphDesc, NodeId,
    ProcessContext, Processor, TransportCommand,
};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 128;
const HZ: f64 = 220.0;
/// Each track's amplitude; four tracks sum to 0.8.
const AMP: f32 = 0.2;
const TRACKS: u64 = 4;

/// A track: a phase-continuous sine that burns `burn` nanoseconds of CPU
/// a block (spinning on the clock, as a heavy plug-in would), and tells
/// `told` the last degradation level it was given.
struct Track {
    phase: f64,
    burn: Arc<AtomicU64>,
    told: Arc<AtomicU8>,
    frames: Arc<AtomicU64>,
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
            let v = AMP * (self.phase * std::f64::consts::TAU).sin() as f32;
            self.phase = (self.phase + HZ / RATE).fract();
            for out in cx.outputs.iter_mut() {
                out[i] = v;
            }
        }
        self.frames.fetch_add(cx.frames as u64, Ordering::Relaxed);
    }
}

/// One rig at a time: each spins a pool of workers, and two at once
/// would steal each other's cores and miss deadlines for that alone.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Rig {
    _alone: MutexGuard<'static, ()>,
    handle: EngineHandle,
    audio: AudioEngine,
    burn: Vec<Arc<AtomicU64>>,
    told: Arc<AtomicU8>,
    frames: Arc<AtomicU64>,
    heard: Vec<f32>,
    host: u64,
}

impl Rig {
    fn new(exec: ExecMode) -> Self {
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let (mut handle, audio) = Engine::new(EngineConfig::new(RATE, BLOCK).with_exec(exec));
        let told = Arc::new(AtomicU8::new(u8::MAX));
        let frames = Arc::new(AtomicU64::new(0));
        let mut burn = Vec::new();
        let mut g = GraphDesc::new();
        for t in 0..TRACKS {
            let b = Arc::new(AtomicU64::new(0));
            burn.push(b.clone());
            g.add(
                NodeId(10 + t),
                0,
                2,
                Track {
                    phase: 0.0,
                    burn: b,
                    told: told.clone(),
                    // Only the first track counts, so `frames` is the
                    // graph's own frames.
                    frames: if t == 0 {
                        frames.clone()
                    } else {
                        Arc::default()
                    },
                },
            )
            .connect(NodeId(10 + t), NodeId(1));
        }
        g.add(NodeId(1), 2, 2, Gain::new(1.0)).set_output(NodeId(1));
        handle.submit(g).unwrap();
        handle.transport(TransportCommand::Play);
        let mut rig = Self {
            _alone: alone,
            handle,
            audio,
            burn,
            told,
            frames,
            heard: Vec::new(),
            host: 0,
        };
        // Adopt the graph and warm up.
        rig.callbacks(8);
        rig
    }

    fn set_burn(&self, share_of_period: f64) {
        let ns = share_of_period * BLOCK as f64 / RATE * 1e9;
        for b in &self.burn {
            b.store(ns as u64, Ordering::Relaxed);
        }
    }

    /// `n` device callbacks back to back.
    fn callbacks(&mut self, n: usize) {
        let mut l = [0.0f32; BLOCK];
        let mut r = [0.0f32; BLOCK];
        for _ in 0..n {
            self.host += 1;
            self.audio
                .process_at(&[], &mut [&mut l[..], &mut r[..]], BLOCK, self.host);
            self.heard.extend_from_slice(&l);
        }
    }

    /// Callbacks a period apart until the level is back to normal: each
    /// step down waits for half a second of calm, in real time (a block
    /// rendered ahead must be ready when the next callback comes). Gives
    /// up after eight seconds; the caller's assertion says so.
    fn recover(&mut self) {
        let until = Instant::now() + Duration::from_secs(8);
        while self.handle.degrade().level != Level::Normal && Instant::now() < until {
            self.paced(32);
        }
    }

    /// `n` callbacks a period apart, as a device makes them; the
    /// slowest callback's time, in periods.
    fn paced(&mut self, n: usize) -> f64 {
        let period = BLOCK as f64 / RATE;
        let mut slowest: f64 = 0.0;
        for _ in 0..n {
            let start = Instant::now();
            let next = start + Duration::from_secs_f64(period);
            self.callbacks(1);
            slowest = slowest.max(start.elapsed().as_secs_f64() / period);
            while Instant::now() < next {
                std::thread::sleep(Duration::from_micros(100));
            }
        }
        slowest
    }
}

/// The steepest step the four-track sine makes by itself.
fn clean_step() -> f32 {
    TRACKS as f32 * AMP * (std::f64::consts::TAU * HZ / RATE) as f32
}

#[test]
fn blocks_the_workers_miss_are_smeared_over_and_played_late_in_order() {
    let mut rig = Rig::new(ExecMode::Parallel { workers: 3 });
    rig.callbacks(40);
    // Four tracks of three periods each: far past the deadline, every
    // block.
    rig.set_burn(3.0);
    rig.callbacks(1);
    let slowest = rig.paced(60);
    let d = rig.handle.degrade();
    assert!(d.misses >= 2, "{d:?}");
    assert!(d.late_blocks >= 1, "{d:?}");
    assert_eq!(d.level, Level::Smear);
    assert!(
        d.rendered_ahead >= 1,
        "a sustained overload renders ahead: {d:?}"
    );
    // The callback thread takes no cluster that would not fit, so it is
    // back on time; but this test thread is not realtime and the other
    // tests of the binary run beside it, so how soon it came back is the
    // overload example's to measure (`examples/overload`), not this test's.
    println!(
        "slowest callback {slowest:.2} periods, {} overruns",
        d.overruns
    );

    rig.set_burn(0.0);
    rig.recover();
    let d = rig.handle.degrade();
    assert_eq!(d.level, Level::Normal, "recovered: {d:?}");
    // Nothing the graph made was dropped: the song waited for each block.
    let heard = rig.heard.len() as u64;
    let made = rig.frames.load(Ordering::Relaxed);
    assert_eq!(made, heard - d.smeared_frames, "{d:?}");
    assert_eq!(rig.handle.position(), made);
    // And no step anywhere: into each smear, round it, back out.
    let step = max_step(&rig.heard[8 * BLOCK..]);
    assert!(
        step < 2.0 * clean_step(),
        "largest step {step}, the sine's own {}",
        clean_step()
    );
}

#[test]
fn a_serial_callback_that_ran_long_is_followed_by_a_smear() {
    let mut rig = Rig::new(ExecMode::Serial);
    rig.callbacks(40);
    rig.set_burn(0.5); // four tracks: two periods
    rig.callbacks(1);
    rig.set_burn(0.0);
    let before = rig.frames.load(Ordering::Relaxed);
    rig.callbacks(1);
    assert_eq!(
        rig.frames.load(Ordering::Relaxed),
        before,
        "the callback after the long one rendered nothing"
    );
    rig.callbacks(100);
    let d = rig.handle.degrade();
    // One long callback, one smear; a preempted test thread may add one.
    assert!(
        d.cascade_skips >= 1 && d.cascade_skips == d.overruns,
        "{d:?}"
    );
    assert_eq!(d.smeared_frames, d.cascade_skips * BLOCK as u64);
    assert!(max_step(&rig.heard[8 * BLOCK..]) < 2.0 * clean_step());
}

#[test]
fn processors_hear_the_level_rise_and_fall() {
    let mut rig = Rig::new(ExecMode::Parallel { workers: 3 });
    assert_eq!(rig.told.load(Ordering::Relaxed), Level::Normal as u8);
    // Each track 0.7 of a period on four threads: loaded, not missing.
    rig.set_burn(0.7);
    let mut seen = vec![Level::Normal];
    for _ in 0..400 {
        rig.paced(1);
        let l = Level::from_u8(rig.told.load(Ordering::Relaxed));
        if seen.last() != Some(&l) {
            seen.push(l);
        }
    }
    assert!(seen.iter().any(|&l| l >= Level::Ease), "rose: {seen:?}");
    rig.set_burn(0.0);
    rig.recover();
    assert_eq!(rig.handle.degrade().level, Level::Normal);
    assert_eq!(rig.told.load(Ordering::Relaxed), Level::Normal as u8);
    let d = rig.handle.degrade();
    assert!(d.level_ups >= 1 && d.level_downs >= 1, "{d:?}");
}

#[test]
fn with_smears_forbidden_a_late_block_is_waited_for() {
    let mut rig = Rig::new(ExecMode::Parallel { workers: 3 });
    rig.handle.set_smear_allowed(false);
    rig.callbacks(20);
    rig.set_burn(3.0);
    rig.callbacks(1);
    rig.set_burn(0.0);
    rig.callbacks(20);
    let d = rig.handle.degrade();
    assert_eq!((d.misses, d.smeared_frames), (0, 0), "{d:?}");
    assert!(d.overruns >= 1, "the long callback ran late: {d:?}");
    assert!(!d.smear_allowed);
    // Every frame is the graph's.
    assert_eq!(rig.frames.load(Ordering::Relaxed), rig.heard.len() as u64);
}

#[test]
fn the_guarded_path_does_not_allocate_while_smearing() {
    let mut rig = Rig::new(ExecMode::Parallel { workers: 3 });
    rig.callbacks(40);
    rig.set_burn(3.0);
    let mut l = [0.0f32; BLOCK];
    let mut r = [0.0f32; BLOCK];
    let audio = &mut rig.audio;
    assert_no_alloc(|| {
        for host in 0..200u64 {
            audio.process_at(&[], &mut [&mut l[..], &mut r[..]], BLOCK, host);
        }
    });
    rig.set_burn(0.0);
    assert!(rig.handle.degrade().misses >= 1);
}

#[test]
fn a_render_after_a_missed_block_waits_for_it_and_runs_at_full_quality() {
    let mut rig = Rig::new(ExecMode::Parallel { workers: 3 });
    rig.set_burn(3.0);
    rig.callbacks(1);
    rig.set_burn(0.0);
    // (Unless this test thread was preempted for the whole block.)
    assert!(rig.handle.degrade().misses <= 1);
    // An offline render (`process`) settles the flight first.
    let mut l = [0.0f32; BLOCK];
    rig.audio.process(&[], &mut [&mut l[..]], BLOCK);
    assert_eq!(rig.told.load(Ordering::Relaxed), Level::Normal as u8);
}
