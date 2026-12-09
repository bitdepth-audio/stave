//! How an idle worker waits for the next piece of work.

use std::hint::spin_loop;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use super::PoolShared;

/// What an idle worker does until work appears.
///
/// Work appears when a block starts or a finishing cluster readies more
/// successors than it keeps for itself. Waking a parked worker costs a
/// syscall on the thread that published the work (possibly the device
/// callback) — the one deliberate syscall on the audio path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WaitStrategy {
    /// Busy-spin with a CPU pause hint. Lowest latency, burns its core.
    Spin,
    /// Spin briefly, then `yield` to the OS scheduler in a loop.
    SpinYield,
    /// Spin for `spin_fraction` of the block period, then park (Tracktion's hybrid).
    SpinThenPark { spin_fraction: f32 },
    /// Park at once (semaphore style, as Ardour); woken by the publisher.
    Park,
}

impl WaitStrategy {
    /// Tracktion-style hybrid with a quarter-period spin window.
    pub const HYBRID: Self = Self::SpinThenPark {
        spin_fraction: 0.25,
    };

    /// Whether this strategy may park, so publishers must wake sleepers.
    pub(crate) fn parks(self) -> bool {
        matches!(self, Self::SpinThenPark { .. } | Self::Park)
    }

    /// Short name for reports.
    pub fn label(self) -> &'static str {
        match self {
            Self::Spin => "spin",
            Self::SpinYield => "spin-yield",
            Self::SpinThenPark { .. } => "spin-park",
            Self::Park => "park",
        }
    }
}

/// Spin before yielding in `SpinYield`.
const YIELD_AFTER: Duration = Duration::from_micros(20);

/// Block worker `me` until the work sequence moves past `seen` or the
/// pool shuts down.
pub(crate) fn wait_for_work(sh: &PoolShared, me: usize, seen: u32) {
    let changed =
        || sh.work_seq.load(Ordering::SeqCst) != seen || sh.shutdown.load(Ordering::Relaxed);
    match sh.wait {
        WaitStrategy::Spin => {
            while !changed() {
                spin_loop();
            }
        }
        WaitStrategy::SpinYield => {
            if !spin_for(YIELD_AFTER, &changed) {
                while !changed() {
                    thread::yield_now();
                }
            }
        }
        WaitStrategy::SpinThenPark { spin_fraction } => {
            let period = sh.period_ns.load(Ordering::Relaxed) as f64;
            let window = Duration::from_nanos((period * f64::from(spin_fraction.max(0.0))) as u64);
            if !spin_for(window, &changed) {
                park(sh, me, seen, &changed);
            }
        }
        WaitStrategy::Park => park(sh, me, seen, &changed),
    }
}

/// Spin until `changed` or `window` elapses; true if it changed.
fn spin_for(window: Duration, changed: &dyn Fn() -> bool) -> bool {
    let start = Instant::now();
    loop {
        for _ in 0..64 {
            if changed() {
                return true;
            }
            spin_loop();
        }
        if start.elapsed() >= window {
            return changed();
        }
    }
}

/// Announce sleep, re-check, then park until woken with new work.
/// On macOS uses Darwin's 32-bit `__ulock_wait` so `signal` wakes all
/// sleeping workers in a single lock-free broadcast syscall.
#[cfg(target_os = "macos")]
fn park(sh: &PoolShared, _me: usize, seen: u32, changed: &dyn Fn() -> bool) {
    // Brief spin (~32 iterations) catches back-to-back successor hand-offs
    // within the same block without a kernel trip.
    for _ in 0..32 {
        if changed() {
            return;
        }
        spin_loop();
    }
    sh.sleepers.fetch_add(1, Ordering::SeqCst);
    while !changed() {
        sh.ulock_wait(seen);
    }
    sh.sleepers.fetch_sub(1, Ordering::Relaxed);
}

#[cfg(not(target_os = "macos"))]
fn park(sh: &PoolShared, me: usize, _seen: u32, changed: &dyn Fn() -> bool) {
    sh.sleeping[me].store(true, Ordering::SeqCst);
    while !changed() {
        thread::park();
    }
    sh.sleeping[me].store(false, Ordering::SeqCst);
}
