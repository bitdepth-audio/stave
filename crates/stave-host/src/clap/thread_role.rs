//! Which CLAP thread role the calling OS thread holds, for the host's
//! `thread-check` extension.
//!
//! CLAP's audio-thread is a role, not a fixed thread: whichever thread is
//! inside the plugin's `process` (or running one of its `thread-pool`
//! tasks) holds it for that call. The main thread is one OS thread for
//! the plugin's life: the thread its main-thread half lives on.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

thread_local! {
    /// Nesting depth of audio-role scopes on this thread.
    static AUDIO: Cell<u32> = const { Cell::new(0) };
    /// This thread's token (0 = not yet assigned).
    static TOKEN: Cell<u64> = const { Cell::new(0) };
}

/// A small, unique, never-reused number for the calling thread (no
/// allocation, unlike `ThreadId` formatting; comparable atomically).
pub(crate) fn token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    TOKEN.with(|t| {
        if t.get() == 0 {
            t.set(NEXT.fetch_add(1, Ordering::Relaxed));
        }
        t.get()
    })
}

/// Whether the calling thread holds the audio role now.
pub(crate) fn in_audio() -> bool {
    AUDIO.with(Cell::get) > 0
}

/// Holds the audio role on this thread until dropped.
pub(crate) struct AudioScope(());

impl AudioScope {
    pub fn enter() -> Self {
        AUDIO.with(|a| a.set(a.get() + 1));
        Self(())
    }
}

impl Drop for AudioScope {
    fn drop(&mut self) {
        AUDIO.with(|a| a.set(a.get().saturating_sub(1)));
    }
}

/// The plugin's main thread, as a token.
#[derive(Debug)]
pub(crate) struct MainThread(AtomicU64);

impl MainThread {
    /// The calling thread is main.
    pub fn here() -> Self {
        Self(AtomicU64::new(token()))
    }

    /// Make the calling thread main (an offline instance moved whole to
    /// another thread: its owner is the only thread calling it).
    pub fn claim(&self) {
        self.0.store(token(), Ordering::Release);
    }

    /// Main and not inside an audio-role call.
    pub fn is_current(&self) -> bool {
        self.0.load(Ordering::Acquire) == token() && !in_audio()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_follow_scopes_and_threads() {
        let main = MainThread::here();
        assert!(main.is_current() && !in_audio());
        {
            let _audio = AudioScope::enter();
            assert!(in_audio() && !main.is_current());
        }
        assert!(main.is_current());
        let other = std::thread::spawn(move || (main.is_current(), token()))
            .join()
            .unwrap();
        assert!(!other.0);
        assert_ne!(other.1, token());
    }
}
