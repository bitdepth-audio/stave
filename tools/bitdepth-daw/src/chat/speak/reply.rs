//! One reply being spoken: its text events, as they stream in, become
//! sentences for the speaker. Text before a tool call is said when the call
//! comes (it is the model saying what it will do); the rest as the reply
//! ends. A hush since the reply began silences the rest of it.

use super::prefs::Prefs;
use super::sentences::Sentences;
use super::speaker::Speaker;
use crate::chat::transcript::Event;

pub struct Reply {
    sentences: Sentences,
    prefs: Prefs,
    /// The hush count when the reply began.
    hushes: u64,
}

impl Reply {
    pub fn new(prefs: Prefs, hushes: u64) -> Reply {
        Reply {
            sentences: Sentences::default(),
            prefs,
            hushes,
        }
    }

    /// Hear one of the reply's events.
    pub fn hear(&mut self, e: &Event, speaker: &mut Speaker) {
        let said = match e {
            Event::Text(t) => self.sentences.push(t),
            Event::ToolCall { .. } | Event::Done { .. } => {
                self.sentences.finish().into_iter().collect()
            }
            // Someone asking by voice may not be looking: the failure is said.
            Event::Error(e) => self
                .sentences
                .finish()
                .into_iter()
                .chain(super::clean::speakable(e))
                .collect(),
            _ => Vec::new(),
        };
        for s in said {
            speaker.say(s, &self.prefs, self.hushes);
        }
    }

    /// The reply ended (or was stopped): whatever is left.
    pub fn end(mut self, speaker: &mut Speaker) {
        if let Some(s) = self.sentences.finish() {
            speaker.say(s, &self.prefs, self.hushes);
        }
    }
}
