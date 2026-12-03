//! Running one configuration against a fake device clock.

use std::time::{Duration, Instant};

use bitdepth_engine::{Engine, EngineConfig, ExecMode, UtilStats};

use crate::graphs::Shape;

pub const SAMPLE_RATE: f64 = 48_000.0;
const WARMUP_BLOCKS: usize = 50;

/// One row of results.
pub struct Row {
    pub graph: String,
    pub frames: usize,
    pub mode: String,
    pub workers: usize,
    pub stats: UtilStats,
    /// Process CPU time (all threads, user + system) per block, µs.
    pub cpu_us: f64,
}

/// Process CPU time so far (getrusage, all threads).
#[cfg(unix)]
fn cpu_time() -> Duration {
    // SAFETY: getrusage writes into the zeroed struct we own.
    let ru = unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut ru);
        ru
    };
    let tv = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

/// Process CPU time so far (GetProcessTimes, all threads).
#[cfg(windows)]
fn cpu_time() -> Duration {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let [mut created, mut exited, mut kernel, mut user] = [zero; 4];
    // SAFETY: the current-process pseudo handle needs no closing; each
    // pointer is to a FILETIME we own.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        );
    }
    // FILETIMEs count 100 ns ticks.
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

/// Run `shape` at `frames` under `exec` for `seconds`, sleeping until
/// each block's deadline and then processing, like a device callback.
pub fn run(shape: Shape, frames: usize, exec: ExecMode, seconds: f64) -> Row {
    let (mut h, mut a) = Engine::new(EngineConfig::new(SAMPLE_RATE, frames).with_exec(exec));
    h.submit(shape.build()).expect("bench graph compiles");
    let mut bufs = [vec![0.0f32; frames], vec![0.0f32; frames]];
    let [l, r] = &mut bufs;
    let mut outs: [&mut [f32]; 2] = [&mut l[..], &mut r[..]];
    let period = Duration::from_secs_f64(frames as f64 / SAMPLE_RATE);
    let blocks = ((seconds * SAMPLE_RATE / frames as f64) as usize).max(20);

    let mut deadline = Instant::now();
    let mut tick = |a: &mut bitdepth_engine::AudioEngine, outs: &mut [&mut [f32]]| {
        deadline += period;
        let now = Instant::now();
        if deadline > now {
            std::thread::sleep(deadline - now);
        } else {
            deadline = now;
        }
        a.process(&[], outs, frames);
    };
    for _ in 0..WARMUP_BLOCKS {
        tick(&mut a, &mut outs);
    }
    h.reset_stats();
    let cpu0 = cpu_time();
    for _ in 0..blocks {
        tick(&mut a, &mut outs);
    }
    let cpu = cpu_time() - cpu0;
    let stats = h.stats();
    let (mode, workers) = match exec {
        ExecMode::Serial => ("serial".to_string(), 1),
        ExecMode::Parallel { workers, wait } => (wait.label().to_string(), workers),
    };
    Row {
        graph: shape.name(),
        frames,
        mode,
        workers,
        stats,
        cpu_us: cpu.as_secs_f64() * 1e6 / blocks as f64,
    }
}
