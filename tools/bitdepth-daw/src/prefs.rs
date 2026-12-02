//! This Mac's settings, kept apart from any session: the audio device and
//! buffer size, and for each device its I/O setup — named input and output
//! ports (like Studio One's Audio I/O Setup) and which outputs are Main.
//! Sessions refer to ports by name, so a song moves between rigs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A named group of device channels (0-based): mono or stereo.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Port {
    pub name: String,
    pub channels: Vec<usize>,
}

/// One device's ports.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct IoSetup {
    pub inputs: Vec<Port>,
    pub outputs: Vec<Port>,
    /// The outputs Main plays on.
    pub main: Vec<usize>,
}

impl IoSetup {
    /// A starting setup from the driver's channel names: inputs and outputs
    /// in stereo pairs, Main on the first pair.
    pub fn from_channels(inputs: &[String], outputs: &[String]) -> IoSetup {
        let pairs = |names: &[String], prefix: &str| -> Vec<Port> {
            (0..names.len())
                .step_by(2)
                .map(|c| {
                    let label = |i: usize| names.get(i).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| format!("{prefix} {}", i + 1));
                    if c + 1 < names.len() {
                        Port { name: format!("{} + {}", label(c), label(c + 1)), channels: vec![c, c + 1] }
                    } else {
                        Port { name: label(c), channels: vec![c] }
                    }
                })
                .collect()
        };
        IoSetup { inputs: pairs(inputs, "In"), outputs: pairs(outputs, "Out"), main: vec![0, 1.min(outputs.len().saturating_sub(1))] }
    }

    pub fn input(&self, name: &str) -> Option<&Port> {
        self.inputs.iter().find(|p| p.name == name)
    }

    pub fn output(&self, name: &str) -> Option<&Port> {
        self.outputs.iter().find(|p| p.name == name)
    }
}

/// The devices to use, by name (`None` = the system default), and the
/// buffer size.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DeviceChoice {
    pub input: Option<String>,
    pub output: Option<String>,
    pub buffer_frames: u32,
}

impl Default for DeviceChoice {
    fn default() -> Self {
        DeviceChoice { input: None, output: None, buffer_frames: 64 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Prefs {
    #[serde(default)]
    pub device: DeviceChoice,
    /// I/O setups by device name.
    #[serde(default)]
    pub io: BTreeMap<String, IoSetup>,
    /// Run Detect Connections the next time the device opens and set up
    /// ports and tracks from what it finds (first-run setup).
    #[serde(default)]
    pub setup_pending: bool,
    /// Projects opened, newest first (Open Recent; the first reopens at launch).
    #[serde(default)]
    pub recent: Vec<PathBuf>,
    /// The browser's sample library folders (empty: the ones found on this Mac).
    #[serde(default)]
    pub library_roots: Vec<PathBuf>,
    /// Folders the browser's Amp models place reads beside the built-in
    /// ones (captures, ~/Documents/NAM, ~/Music/NAM, ~/Downloads).
    #[serde(default)]
    pub model_folders: Vec<PathBuf>,
    /// Low-latency monitoring: while a track monitors its live input,
    /// plugins with large latency leave its path (see `rig::LOW_LATENCY_LIMIT`).
    #[serde(default = "on")]
    pub low_latency_monitoring: bool,
    /// The browser's preview level, dB (before Main's fader).
    #[serde(default = "preview_db")]
    pub preview_db: f32,
    /// Plugin development (the Develop window).
    #[serde(default)]
    pub develop: crate::develop::settings::DevelopSettings,
    /// The chat window's providers and size (API keys are in the Keychain).
    #[serde(default)]
    pub chat: crate::chat::providers::ChatPrefs,
    /// Where these settings were loaded from; settings that were not (a
    /// test's) are never saved over this Mac's.
    #[serde(skip)]
    file: Option<PathBuf>,
}

fn on() -> bool {
    true
}

/// Previews start quiet: someone may be nearby.
fn preview_db() -> f32 {
    -24.0
}

fn path() -> PathBuf {
    crate::projects::support().join("prefs.json")
}

impl Prefs {
    /// This Mac's settings (defaults if there are none yet). Unreadable
    /// settings must not keep Bitdepth from starting: they are set aside
    /// (`prefs.json.unreadable`), the defaults are used, and why is returned.
    pub fn load() -> (Prefs, Option<String>) {
        let fresh = || Prefs { preview_db: preview_db(), ..Prefs::default() };
        let (mut prefs, problem) = match std::fs::read(path()) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(p) => (p, None),
                Err(e) => {
                    let aside = path().with_extension("json.unreadable");
                    let _ = std::fs::rename(path(), &aside);
                    (fresh(), Some(format!("your settings could not be read ({e}), so they were reset; the old file is {}", aside.display())))
                }
            },
            Err(_) => (fresh(), None),
        };
        prefs.file = Some(path());
        (prefs, problem)
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(p) = self.file.clone() else { return Ok(()) };
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        // Atomically: a crash mid-write must not leave settings that cannot be read.
        crate::projects::atomic::write(&p, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_starts_in_stereo_pairs_from_the_driver_names() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let io = IoSetup::from_channels(&names(&["MIC 1", "MIC 2", "LINE 3"]), &names(&["MON L", "MON R"]));
        assert_eq!(io.inputs, vec![Port { name: "MIC 1 + MIC 2".into(), channels: vec![0, 1] }, Port { name: "LINE 3".into(), channels: vec![2] }]);
        assert_eq!(io.main, vec![0, 1]);
    }

    #[test]
    fn settings_from_before_the_chat_get_its_defaults_and_round_trip() {
        let old: Prefs = serde_json::from_str(r#"{"device":{"input":null,"output":null,"buffer_frames":128},"preview_db":-20.0}"#).unwrap();
        assert_eq!(old.chat, crate::chat::providers::ChatPrefs::default());
        assert_eq!(old.chat.providers[0].name, "Claude Code");
        let mut p = old.clone();
        p.chat.selected = "elsewhere".into();
        p.chat.size = [600.0, 700.0];
        let back: Prefs = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(back.chat, p.chat);
        assert_eq!(back.device.buffer_frames, 128);
    }
}
