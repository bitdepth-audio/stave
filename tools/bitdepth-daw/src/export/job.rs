//! A render in progress, shared by the render thread, the window (its
//! progress bar and Cancel) and the API (which waits for the result).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::loudness::Loudness;

/// What a finished render produced.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// The files written.
    pub files: Vec<PathBuf>,
    /// The mixdown's loudness (exports).
    pub loudness: Option<Loudness>,
}

pub struct Job {
    /// "Export", "Bounce" or "Freeze".
    pub what: &'static str,
    /// Progress, millionths.
    done: AtomicU32,
    cancel: AtomicBool,
    result: Mutex<Option<Result<Outcome, String>>>,
}

impl Job {
    pub fn new(what: &'static str) -> Arc<Job> {
        Arc::new(Job {
            what,
            done: AtomicU32::new(0),
            cancel: AtomicBool::new(false),
            result: Mutex::new(None),
        })
    }

    /// How far along, 0…1.
    pub fn progress(&self) -> f32 {
        self.done.load(Relaxed) as f32 / 1e6
    }

    pub fn set_progress(&self, fraction: f64) {
        self.done
            .store((fraction.clamp(0.0, 1.0) * 1e6) as u32, Relaxed);
    }

    /// Ask the render to stop (it ends with an error, writing nothing).
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    pub fn finish(&self, result: Result<Outcome, String>) {
        *self
            .result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
    }

    /// The result, once finished.
    pub fn result(&self) -> Option<Result<Outcome, String>> {
        self.result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Wait for the result.
    pub fn wait(&self) -> Result<Outcome, String> {
        loop {
            if let Some(r) = self.result() {
                return r;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
