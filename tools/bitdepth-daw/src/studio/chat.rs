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
