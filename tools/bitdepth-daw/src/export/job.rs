//! A render in progress, shared by the render thread, the window (its
//! progress bar and Cancel) and the API (which waits for the result).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};

use super::loudness::Loudness;

/// What kind of offline render this job performs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RenderKind {
    Export,
    Bounce,
    Freeze,
    #[cfg(test)]
    Test,
}

impl RenderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Export => "Export",
            Self::Bounce => "Bounce",
            Self::Freeze => "Freeze",
            #[cfg(test)]
            Self::Test => "test",
        }
    }
}

/// What a finished render produced.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// The files written.
    pub files: Vec<PathBuf>,
    /// The mixdown's loudness (exports).
    pub loudness: Option<Loudness>,
}

/// Why a render produced nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum RenderError {
    /// The user cancelled it (not a failure: nothing is reported).
    Cancelled,
    /// It failed.
    Failed(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::Cancelled => f.write_str("cancelled"),
            RenderError::Failed(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<String> for RenderError {
    fn from(e: String) -> Self {
        RenderError::Failed(e)
    }
}

impl From<RenderError> for String {
    fn from(e: RenderError) -> Self {
        e.to_string()
    }
}

pub struct Job {
    pub what: RenderKind,
    /// Progress, millionths.
    done: AtomicU32,
    cancel: AtomicBool,
    result: Mutex<Option<Result<Outcome, RenderError>>>,
    done_cv: Condvar,
}

impl Job {
    pub fn new(what: RenderKind) -> Arc<Job> {
        Arc::new(Job {
            what,
            done: AtomicU32::new(0),
            cancel: AtomicBool::new(false),
            result: Mutex::new(None),
            done_cv: Condvar::new(),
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

    pub fn finish(&self, result: Result<Outcome, RenderError>) {
        *self
            .result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result);
        self.done_cv.notify_all();
    }

    /// The result, once finished.
    pub fn result(&self) -> Option<Result<Outcome, RenderError>> {
        self.result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Wait for the result without polling.
    pub fn wait(&self) -> Result<Outcome, RenderError> {
        let mut guard = self
            .result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(r) = guard.as_ref() {
                return r.clone();
            }
            guard = self
                .done_cv
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}
