//! The collector thread: frees retired schedules off the audio thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::ring::Consumer;
use crate::Schedule;

/// How often the collector looks for retired schedules.
const POLL: Duration = Duration::from_millis(5);

/// Owns the retirement ring's consumer and drops whatever arrives —
/// schedules with their processors, delay lines and buffers. It polls
/// rather than being woken, so retiring costs the audio thread no syscall.
pub(crate) struct Collector {
    stop: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Collector {
    pub(crate) fn spawn(mut rx: Consumer<Box<Schedule>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let started = Arc::new(AtomicBool::new(false));
        let up = started.clone();
        let join = thread::Builder::new()
            .name("bitdepth-collector".into())
            .spawn(move || {
                up.store(true, Ordering::Release);
                loop {
                    while let Some(s) = rx.pop() {
                        drop(s);
                    }
                    if flag.load(Ordering::Acquire) && rx.is_empty() {
                        return;
                    }
                    thread::sleep(POLL);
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

impl Collector {
    /// Whether the collector thread is running.
    pub(crate) fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}
