//! When the chat speaks its replies and in which voice, kept in this
//! Mac's prefs with the rest of the chat's settings.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Off,
    /// Only replies to what was asked by voice (Bitdepth Voice).
    #[default]
    Voice,
    Always,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Off, Mode::Voice, Mode::Always];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Voice => "Voice only",
            Mode::Always => "Always",
        }
    }

    /// Whether a reply to a message is spoken (`voice`: it was asked by voice).
    pub fn speaks(self, voice: bool) -> bool {
        match self {
            Mode::Off => false,
            Mode::Voice => voice,
            Mode::Always => true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Prefs {
    pub mode: Mode,
    /// A macOS voice for `say` (empty: the system's own).
    pub system_voice: String,
    /// An ElevenLabs voice id: used when its key is in
    /// ~/.config/elevenlabs/key (empty: the macOS voice).
    pub elevenlabs_voice: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_decide_and_old_prefs_get_the_default() {
        assert!(!Mode::Off.speaks(true));
        assert!(Mode::Voice.speaks(true) && !Mode::Voice.speaks(false));
        assert!(Mode::Always.speaks(false));
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(p.mode, Mode::Voice);
        let p: Prefs = serde_json::from_str(r#"{"mode":"always"}"#).unwrap();
        assert_eq!(p.mode, Mode::Always);
    }
}
