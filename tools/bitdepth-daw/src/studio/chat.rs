//! The chat window's settings (its providers and size), kept in this
//! Mac's prefs beside the device's; API keys are in the Keychain instead.

use super::{lock, Shared};
use crate::chat::providers::ChatPrefs;

pub fn chat_prefs(st: &Shared) -> ChatPrefs {
    lock(st).prefs.chat.clone()
}

pub fn set_chat_prefs(st: &Shared, chat: ChatPrefs) -> Result<(), String> {
    let mut s = lock(st);
    s.prefs.chat = chat;
    s.prefs.save()
}

/// Leave a message for the chat window (POST /api/chat) and wake it; it
/// sends the message on its next frame. Refused when no window is open
/// (headless) or the chat is busy.
pub fn ask_chat(st: &Shared, text: &str) -> Result<(), String> {
    let mut s = lock(st);
    if s.on_change.is_none() {
        return Err("Bloom is running without its window, so there is no chat to send to".into());
    }
    s.chat_inbox.ask(text)?;
    s.wake_pending = true;
    Ok(())
}

/// The message the API left for the chat window, taken.
pub fn take_chat_message(st: &Shared) -> Option<String> {
    lock(st).chat_inbox.take()
}

/// The chat window says whether a reply is running (only when it changes).
pub fn set_chat_running(st: &Shared, running: bool) {
    lock(st).chat_inbox.set_running(running);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn a_message_needs_the_window_and_wakes_it() {
        let st = super::super::test_shared(Vec::new());
        assert!(ask_chat(&st, "mute the drums")
            .unwrap_err()
            .contains("without its window"));
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        super::super::on_change(&st, move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        ask_chat(&st, "mute the drums").unwrap();
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            1,
            "the window is woken to pick it up"
        );
        assert_eq!(take_chat_message(&st).as_deref(), Some("mute the drums"));
        set_chat_running(&st, true);
        assert!(ask_chat(&st, "solo the bass").is_err());
        set_chat_running(&st, false);
        ask_chat(&st, "solo the bass").unwrap();
    }
}
