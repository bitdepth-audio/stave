//! Whether Bloom is speaking, shared between the speaker's thread, the
//! chat window and the API (GET /api/chat/speech, POST /api/chat/hush):
//! Bitdepth Voice stops listening while Bloom talks, and a press of its
//! push-to-talk key hushes it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use crate::Instant;

#[derive(Debug, Default)]
pub struct Activity {
    speaking: AtomicBool,
    /// How many times speech was hushed: a sentence queued before the
    /// latest hush is never said.
    hushes: AtomicU64,
    /// When the last sentence ended (or was cut off).
    quiet_since: Mutex<Option<Instant>>,
}

/// What the API answers.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Status {
    pub speaking: bool,
    /// Milliseconds since Bloom last stopped speaking (0 while it speaks;
    /// `None` if it has not spoken since it started).
    pub quiet_ms: Option<u64>,
}

impl Activity {
    /// Stop what is being said and drop what is queued.
    pub fn hush(&self) {
        self.hushes.fetch_add(1, Ordering::SeqCst);
    }

    pub fn hushes(&self) -> u64 {
        self.hushes.load(Ordering::SeqCst)
    }

    /// The speaker's thread started saying something.
    pub fn started(&self) {
        self.speaking.store(true, Ordering::SeqCst);
    }

    /// The speaker's thread has nothing more to say for now.
    pub fn stopped(&self) {
        *self
            .quiet_since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
        self.speaking.store(false, Ordering::SeqCst);
    }

    pub fn status(&self) -> Status {
        if self.speaking.load(Ordering::SeqCst) {
            return Status {
                speaking: true,
                quiet_ms: Some(0),
            };
        }
        let since = *self
            .quiet_since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Status {
            speaking: false,
            quiet_ms: since.map(|t| t.elapsed().as_millis() as u64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_follows_the_speaker() {
        let a = Activity::default();
        assert_eq!(
            a.status(),
            Status {
                speaking: false,
                quiet_ms: None
            },
            "never spoke"
        );
        a.started();
        assert_eq!(a.status().quiet_ms, Some(0));
        assert!(a.status().speaking);
        a.stopped();
        let s = a.status();
        assert!(
            !s.speaking && s.quiet_ms.is_some_and(|ms| ms < 1000),
            "{s:?}"
        );
        let h = a.hushes();
        a.hush();
        assert_eq!(a.hushes(), h + 1);
    }
}
