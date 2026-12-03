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
                    let label = |i: usize| {
                        names
                            .get(i)
                            .filter(|n| !n.is_empty())
                            .cloned()
                            .unwrap_or_else(|| format!("{prefix} {}", i + 1))
                    };
                    if c + 1 < names.len() {
                        Port {
                            name: format!("{} + {}", label(c), label(c + 1)),
                            channels: vec![c, c + 1],
                        }
                    } else {
                        Port {
                            name: label(c),
                            channels: vec![c],
                        }
                    }
                })
                .collect()
        };
        IoSetup {
            inputs: pairs(inputs, "In"),
            outputs: pairs(outputs, "Out"),
            main: vec![0, 1.min(outputs.len().saturating_sub(1))],
        }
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
    /// How the engine spreads the graph over threads (a change rebuilds
    /// the engine on the same devices).
    #[serde(default)]
    pub engine: EngineChoice,
}

impl Default for DeviceChoice {
    fn default() -> Self {
        DeviceChoice {
            input: None,
            output: None,
            buffer_frames: 64,
            engine: EngineChoice::default(),
        }
    }
}

/// The engine's threads: how many run the graph (the device callback is
/// one of them; 0 = one per performance core) and how an idle one waits.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct EngineChoice {
    #[serde(default)]
    pub threads: u32,
    #[serde(default)]
    pub wait: WaitChoice,
}

/// How an idle engine thread waits for work.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum WaitChoice {
    /// Sleep at once; the publisher wakes it (Ardour's semaphores).
    #[default]
    Park,
    /// Spin for `spin` of the block period, then sleep (Tracktion's hybrid):
    /// threads stay hot across the gap between blocks.
    Hybrid { spin: f32 },
    /// Never sleep: lowest latency, burns a core per thread.
    Spin,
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

/// The buffer sizes a saved setting may ask for, in frames.
pub const BUFFER_RANGE: std::ops::RangeInclusive<u32> = 16..=8192;
/// Channels on a device a port may name.
const MAX_CHANNELS: usize = 1024;

impl Prefs {
    /// Settings as on a Mac that has none yet.
    pub fn fresh() -> Prefs {
        Prefs {
            preview_db: preview_db(),
            ..Prefs::default()
        }
    }

    /// Whether these settings can be used: refused before they replace this Mac's.
    pub fn check(&self) -> Result<(), String> {
        let frames = self.device.buffer_frames;
        if !BUFFER_RANGE.contains(&frames) {
            return Err(format!(
                "a buffer of {frames} samples is outside {}–{}",
                BUFFER_RANGE.start(),
                BUFFER_RANGE.end()
            ));
        }
        if !self.preview_db.is_finite() || !(-120.0..=24.0).contains(&self.preview_db) {
            return Err(format!(
                "the preview level {} dB is out of range",
                self.preview_db
            ));
        }
        for (device, io) in &self.io {
            for (what, ports) in [("input", &io.inputs), ("output", &io.outputs)] {
                for (i, p) in ports.iter().enumerate() {
                    if p.name.trim().is_empty() {
                        return Err(format!("{device}: an {what} port has no name"));
                    }
                    if ports[..i].iter().any(|q| q.name == p.name) {
                        return Err(format!("{device}: two {what} ports are named “{}”", p.name));
                    }
                    if p.channels.is_empty()
                        || p.channels.len() > 2
                        || p.channels.iter().any(|c| *c >= MAX_CHANNELS)
                    {
                        return Err(format!(
                            "{device}: {what} port “{}” needs one or two channels",
                            p.name
                        ));
                    }
                }
            }
            if io.main.iter().any(|c| *c >= MAX_CHANNELS) {
                return Err(format!(
                    "{device}: Main names a channel the device cannot have"
                ));
            }
        }
        if let Some(p) = self
            .library_roots
            .iter()
            .chain(&self.model_folders)
            .find(|p| !p.is_absolute())
        {
            return Err(format!("the folder {} is not a full path", p.display()));
        }
        Ok(())
    }

    /// Take `other`'s settings, keeping this Mac's Open Recent list and
    /// where these settings are saved.
    pub fn take_settings(&mut self, other: Prefs) {
        let recent = std::mem::take(&mut self.recent);
        let file = self.file.take();
        *self = Prefs {
            recent,
            file,
            ..other
        };
    }

    /// These settings without this Mac's history (Open Recent), to move to another.
    pub fn portable(&self) -> Prefs {
        Prefs {
            recent: Vec::new(),
            file: None,
            ..self.clone()
        }
    }

    /// This Mac's settings (defaults if there are none yet). Unreadable
    /// settings must not keep Bitdepth from starting: they are set aside
    /// (`prefs.json.unreadable`), the defaults are used, and why is returned.
    pub fn load() -> (Prefs, Option<String>) {
        let fresh = Prefs::fresh;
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
        let Some(p) = self.file.clone() else {
            return Ok(());
        };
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
        let io = IoSetup::from_channels(
            &names(&["MIC 1", "MIC 2", "LINE 3"]),
            &names(&["MON L", "MON R"]),
        );
        assert_eq!(
            io.inputs,
            vec![
                Port {
                    name: "MIC 1 + MIC 2".into(),
                    channels: vec![0, 1]
                },
                Port {
                    name: "LINE 3".into(),
                    channels: vec![2]
                }
            ]
        );
        assert_eq!(io.main, vec![0, 1]);
    }

    #[test]
    fn settings_from_before_the_chat_get_its_defaults_and_round_trip() {
        let old: Prefs = serde_json::from_str(
            r#"{"device":{"input":null,"output":null,"buffer_frames":128},"preview_db":-20.0}"#,
        )
        .unwrap();
        assert_eq!(old.chat, crate::chat::providers::ChatPrefs::default());
        assert_eq!(old.chat.providers[0].name, "Claude Code");
        let mut p = old.clone();
        p.chat.selected = "elsewhere".into();
        p.chat.size = [600.0, 700.0];
        let back: Prefs = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(back.chat, p.chat);
        assert_eq!(back.device.buffer_frames, 128);
    }

    #[test]
    fn settings_are_checked_and_taken_without_this_macs_history() {
        let mut p = Prefs::fresh();
        assert!(p.check().is_ok());
        p.device.buffer_frames = 3;
        assert!(p.check().is_err());
        p.device.buffer_frames = 128;
        p.preview_db = f32::NAN;
        assert!(p.check().is_err());
        p.preview_db = -12.0;
        let port = |n: &str, ch: Vec<usize>| Port {
            name: n.into(),
            channels: ch,
        };
        p.io.insert(
            "Dev".into(),
            IoSetup {
                inputs: vec![port("A", vec![0]), port("A", vec![1])],
                ..Default::default()
            },
        );
        assert!(p.check().unwrap_err().contains("two input ports"));
        p.io.insert(
            "Dev".into(),
            IoSetup {
                inputs: vec![port("A", vec![0, 1, 2])],
                ..Default::default()
            },
        );
        assert!(p.check().is_err());
        p.io.clear();
        p.library_roots = vec![PathBuf::from("relative/samples")];
        assert!(p.check().is_err());
        // Absolute on every OS (a Windows path needs its drive).
        p.library_roots = vec![std::env::temp_dir().join("Samples")];
        p.recent = vec![PathBuf::from("/elsewhere/Song")];
        assert!(p.check().is_ok());
        assert!(p.portable().recent.is_empty());

        let mut mine = Prefs {
            recent: vec![PathBuf::from("/Music/Mine")],
            ..Prefs::fresh()
        };
        mine.take_settings(p.clone());
        assert_eq!(mine.recent, vec![PathBuf::from("/Music/Mine")]);
        assert_eq!(mine.device.buffer_frames, 128);
        assert_eq!(mine.library_roots, p.library_roots);
    }
}
