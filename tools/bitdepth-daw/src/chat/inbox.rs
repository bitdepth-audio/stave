//! Messages for the chat window that arrive from outside it (POST
//! /api/chat: Bitdepth Voice, scripts). The API thread leaves one here;
//! the window picks it up on its next frame and sends it exactly as if it
//! had been typed. One at a time: a message is refused while another is
//! waiting or a reply is running, never queued behind it.

/// Longest message accepted (a spoken request is a sentence or two).
pub const MAX_CHARS: usize = 4000;

/// A message left for the window.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub text: String,
    /// Asked by voice (Bitdepth Voice): its reply may be spoken.
    pub voice: bool,
}

#[derive(Debug, Default)]
pub struct Inbox {
    pending: Option<Message>,
    /// The window is working on a reply (it says so each time that changes).
    running: bool,
}

impl Inbox {
    /// Leave `text` for the window. Refused (and nothing left) when it is
    /// empty, too long, or the chat is busy.
    pub fn ask(&mut self, text: &str, voice: bool) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("chat needs text=MESSAGE (or the message as the body)".into());
        }
        if text.chars().count() > MAX_CHARS {
            return Err(format!("the message is longer than {MAX_CHARS} characters"));
        }
        if self.running {
            return Err(
                "the chat is already working on a reply: wait for it, or press Stop".into(),
            );
        }
        if self.pending.is_some() {
            return Err("the chat has not picked up the last message yet".into());
        }
        self.pending = Some(Message {
            text: text.to_string(),
            voice,
        });
        Ok(())
    }

    /// The message waiting for the window, taken.
    pub fn take(&mut self) -> Option<Message> {
        self.pending.take()
    }

    pub fn set_running(&mut self, running: bool) {
        self.running = running;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_message_at_a_time_and_none_while_a_reply_runs() {
        let mut b = Inbox::default();
        assert!(b.ask("   ", false).is_err(), "blank is refused");
        assert!(
            b.ask(&"x".repeat(MAX_CHARS + 1), false).is_err(),
            "too long is refused"
        );
        b.ask("  mute the drums ", true).unwrap();
        assert!(b
            .ask("set the tempo to 96", false)
            .unwrap_err()
            .contains("not picked up"));
        assert_eq!(
            b.take(),
            Some(Message {
                text: "mute the drums".into(),
                voice: true
            }),
            "trimmed, and asked by voice"
        );
        assert_eq!(b.take(), None, "taken once");
        b.set_running(true);
        assert!(b
            .ask("set the tempo to 96", false)
            .unwrap_err()
            .contains("already working"));
        assert_eq!(b.take(), None, "a refused message is not left behind");
        b.set_running(false);
        b.ask("set the tempo to 96", false).unwrap();
    }
}
