//! The collector thread: frees retired schedules off the audio thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::ring::Consumer;
use crate::Schedule;
use stave_harmony::HarmonyContext;

/// Owned buffers that must be reclaimed away from the audio thread.
pub(crate) enum Retired {
    Schedule { _schedule: Box<Schedule> },
    Harmony { _lane: Box<[(u64, HarmonyContext)]> },
}

/// How often the collector looks for retired schedules (reclaimed off the
/// audio thread; `Drop` unparks it immediately on shutdown).
const POLL: Duration = Duration::from_millis(50);

/// Owns the retirement ring's consumer and drops whatever arrives —
/// schedules with their processors, delay lines and buffers. It polls
/// rather than being woken, so retiring costs the audio thread no syscall.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Collector {
    stop: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Collector {
    pub(crate) fn spawn(mut rx: Consumer<Retired>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let started = Arc::new(AtomicBool::new(false));
        let up = started.clone();
        let join = thread::Builder::new()
            .name("bitdepth-collector".into())
            .spawn(move || {
                up.store(true, Ordering::Release);
                loop {
                    while let Some(retired) = rx.pop() {
                        drop(retired);
                    }
                    if flag.load(Ordering::Acquire) && rx.is_empty() {
                        return;
                    }
                    thread::park_timeout(POLL);
                }
            })
            .expect("spawn engine collector");
        Self {
            stop,
            started,
            join: Some(join),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Collector {
    /// Whether the collector thread is running.
    pub(crate) fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Collector {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            j.thread().unpark();
            let _ = j.join();
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct Collector {
    rx: Consumer<Retired>,
}

#[cfg(target_arch = "wasm32")]
impl Collector {
    pub(crate) fn spawn(rx: Consumer<Retired>) -> Self {
        Self { rx }
    }
    pub(crate) fn started(&self) -> bool {
        true
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Collector {
    fn drop(&mut self) {
        while let Some(retired) = self.rx.pop() {
            drop(retired);
        }
    }
}
