//! The settings' MIDI section: which controllers play, and which are
//! MPE controllers that send no MPE configuration message of their own.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// MIDI input settings, by source name (CoreMIDI's display name, which
/// stays the same across replugs).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Midi {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub devices: BTreeMap<String, Device>,
}

/// One controller's settings.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Device {
    /// Its notes and controllers play (off: ignored).
    #[serde(default = "on")]
    pub enabled: bool,
    /// Read it as MPE (a lower zone of 15 member channels) even without
    /// an MPE configuration message; off follows what it sends.
    #[serde(default)]
    pub mpe: bool,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            enabled: true,
            mpe: false,
        }
    }
}

fn on() -> bool {
    true
}

impl Midi {
    /// Source `name`'s settings (a source never set up plays, as sent).
    pub fn device(&self, name: &str) -> Device {
        self.devices.get(name).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_default_to_playing_as_sent_and_round_trip() {
        let mut m = Midi::default();
        assert_eq!(m.device("Seaboard"), Device::default());
        m.devices.insert(
            "LinnStrument".into(),
            Device {
                enabled: true,
                mpe: true,
            },
        );
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(
            json,
            r#"{"devices":{"LinnStrument":{"enabled":true,"mpe":true}}}"#
        );
        assert_eq!(serde_json::from_str::<Midi>(&json).unwrap(), m);
        assert_eq!(serde_json::from_str::<Midi>("{}").unwrap(), Midi::default());
    }
}
