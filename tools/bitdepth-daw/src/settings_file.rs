//! Settings management, as Studio One and Live have it: this Mac's
//! settings (`prefs.json`: the audio devices, each device's I/O setup, the
//! library and model folders, the preview level) and key commands
//! (`keymap.json`) move between Macs as one `.bloomsettings` file.
//!
//! An imported file is checked whole before anything is replaced, and
//! the settings it replaces are kept first, in the same format, in
//! `Settings Backups/` (so a backup can be imported back). Open Recent is
//! this Mac's history, not a setting: it is never exported, imported or
//! reset.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::keys::{self, KeyEntry};
use crate::prefs::Prefs;

/// The settings file's extension.
pub const EXTENSION: &str = "bloomsettings";
/// What a settings file says it is.
const FORMAT: &str = "bloom-settings";
/// The newest format this build reads and the one it writes.
const VERSION: u32 = 1;
/// Settings backups kept.
pub const KEEP: usize = 10;

/// A settings file.
#[derive(Serialize, Deserialize, Debug)]
pub struct Bundle {
    format: String,
    version: u32,
    pub prefs: Prefs,
    /// The key commands; `None`: the defaults.
    pub keymap: Option<Vec<KeyEntry>>,
}

impl Bundle {
    /// `prefs` (less this Mac's history) and `keymap` as a settings file.
    pub fn new(prefs: &Prefs, keymap: Option<Vec<KeyEntry>>) -> Bundle {
        Bundle {
            format: FORMAT.into(),
            version: VERSION,
            prefs: prefs.portable(),
            keymap,
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec_pretty(self).map_err(|e| e.to_string())
    }

    /// Read a settings file, refusing anything that is not one this build
    /// can use whole: another format, a newer version, settings out of
    /// range or key commands that clash.
    pub fn parse(bytes: &[u8]) -> Result<Bundle, String> {
        #[derive(Deserialize)]
        struct Head {
            format: Option<String>,
            version: Option<u32>,
        }
        let head: Head = serde_json::from_slice(bytes)
            .map_err(|e| format!("this is not a Bloom settings file ({e})"))?;
        if head.format.as_deref() != Some(FORMAT) {
            return Err("this is not a Bloom settings file".into());
        }
        match head.version {
            Some(v) if v > VERSION => {
                return Err(format!(
                "these settings come from a newer Bloom (format {v}); update Bloom to import them"
            ))
            }
            Some(_) => {}
            None => return Err("this settings file has no version".into()),
        }
        let b: Bundle = serde_json::from_slice(bytes)
            .map_err(|e| format!("the settings file could not be read: {e}"))?;
        b.prefs.check()?;
        if let Some(k) = &b.keymap {
            keys::Keymap::from_entries(k)
                .map_err(|e| format!("the key commands cannot be used: {e}"))?;
        }
        Ok(b)
    }
}

/// Where settings backups go.
pub fn backups() -> PathBuf {
    crate::projects::support().join("Settings Backups")
}

/// This Mac's key commands file, as a settings file holds it.
pub fn current_keymap() -> Result<Option<Vec<KeyEntry>>, String> {
    keys::read_file(&keys::path())
}

/// Keep `current` in `dir` as `Settings [time].bloomsettings` (only the
/// newest `KEEP` stay); returns the file written.
pub fn backup(dir: &Path, current: &Bundle) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let file = dir.join(format!(
        "Settings [{}].{EXTENSION}",
        crate::projects::backup::stamp()
    ));
    crate::projects::atomic::write(&file, &current.to_bytes()?)?;
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with("Settings [") && n.ends_with(&format!("].{EXTENSION}"))
            })
        })
        .collect();
    all.sort();
    for old in all.iter().take(all.len().saturating_sub(KEEP)) {
        std::fs::remove_file(old)
            .map_err(|e| format!("could not remove {}: {e}", old.display()))?;
    }
    Ok(file)
}

/// Make `keymap` the key commands file at `path` (`None`: remove it, so
/// the defaults apply).
pub fn write_keymap(path: &Path, keymap: Option<&[KeyEntry]>) -> Result<(), String> {
    match keymap {
        Some(k) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)
                    .map_err(|e| format!("could not make {}: {e}", dir.display()))?;
            }
            crate::projects::atomic::write(path, &keys::file_bytes(k)?)
        }
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("could not remove {}: {e}", path.display()))
            }
            _ => Ok(()),
        },
    }
}

/// A settings file's name for `path` if it lacks the extension.
pub fn with_extension(path: PathBuf) -> PathBuf {
    if path.extension().is_some_and(|e| e == EXTENSION) {
        path
    } else {
        let mut name = path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(format!(".{EXTENSION}"));
        path.with_file_name(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{default_entries, Command};

    fn sample() -> Prefs {
        let mut p = Prefs::fresh();
        p.device.buffer_frames = 256;
        p.device.output = Some("UAD Apollo".into());
        // Absolute on every OS (a Windows path needs its drive).
        p.library_roots = vec![std::env::temp_dir().join("Samples")];
        p.recent = vec![std::env::temp_dir().join("Bitdepth/Song")];
        p
    }

    #[test]
    fn settings_round_trip_without_open_recent() {
        let mut keymap = default_entries();
        keymap.push(KeyEntry {
            keys: "cmd+alt+e".into(),
            command: Command::ExportSettings,
        });
        let b = Bundle::new(&sample(), Some(keymap.clone()));
        let back = Bundle::parse(&b.to_bytes().unwrap()).unwrap();
        assert_eq!(back.prefs.device, sample().device);
        assert_eq!(back.prefs.library_roots, sample().library_roots);
        assert!(
            back.prefs.recent.is_empty(),
            "this Mac's history stays on it"
        );
        assert_eq!(back.keymap, Some(keymap));
        let defaults = Bundle::parse(&Bundle::new(&sample(), None).to_bytes().unwrap()).unwrap();
        assert_eq!(defaults.keymap, None);
    }

    #[test]
    fn a_file_that_cannot_be_used_whole_is_refused() {
        assert!(Bundle::parse(b"{}")
            .unwrap_err()
            .contains("not a Bloom settings file"));
        assert!(Bundle::parse(b"nonsense").is_err());
        assert!(Bundle::parse(br#"{"format":"bloom-settings"}"#)
            .unwrap_err()
            .contains("no version"));
        assert!(
            Bundle::parse(br#"{"format":"bloom-settings","version":99,"prefs":{}}"#)
                .unwrap_err()
                .contains("newer Bloom")
        );
        let mut bad = sample();
        bad.device.buffer_frames = 1;
        assert!(Bundle::parse(&Bundle::new(&bad, None).to_bytes().unwrap())
            .unwrap_err()
            .contains("buffer"));
        let clash = vec![
            KeyEntry {
                keys: "cmd+s".into(),
                command: Command::SaveProject,
            },
            KeyEntry {
                keys: "cmd+s".into(),
                command: Command::Export,
            },
        ];
        let mut v: serde_json::Value =
            serde_json::from_slice(&Bundle::new(&sample(), None).to_bytes().unwrap()).unwrap();
        v["keymap"] = serde_json::to_value(&clash).unwrap();
        assert!(Bundle::parse(&serde_json::to_vec(&v).unwrap())
            .unwrap_err()
            .contains("key commands"));
        // Fields this build does not know (a later minor addition) do not stop the rest.
        v["keymap"] = serde_json::Value::Null;
        v["prefs"]["something_new"] = serde_json::json!(true);
        assert!(Bundle::parse(&serde_json::to_vec(&v).unwrap()).is_ok());
    }

    #[test]
    fn backups_are_importable_and_only_the_newest_are_kept() {
        let dir = crate::projects::scratch("settings-backups");
        let mut last = PathBuf::new();
        for i in 0..(KEEP + 3) {
            let mut p = sample();
            p.device.buffer_frames = 64 + i as u32;
            last = backup(&dir, &Bundle::new(&p, None)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), KEEP);
        let back = Bundle::parse(&std::fs::read(&last).unwrap()).unwrap();
        assert_eq!(back.prefs.device.buffer_frames, 64 + KEEP as u32 + 2);
    }

    #[test]
    fn the_keymap_file_is_written_or_removed() {
        let dir = crate::projects::scratch("settings-keymap");
        let path = dir.join("keymap.json");
        write_keymap(&path, Some(&default_entries())).unwrap();
        assert_eq!(keys::read_file(&path).unwrap(), Some(default_entries()));
        write_keymap(&path, None).unwrap();
        assert!(!path.exists());
        write_keymap(&path, None).unwrap();
    }

    #[test]
    fn exported_files_get_the_extension() {
        assert_eq!(
            with_extension(PathBuf::from("/x/Mine")),
            PathBuf::from("/x/Mine.bloomsettings")
        );
        assert_eq!(
            with_extension(PathBuf::from("/x/Mine.bloomsettings")),
            PathBuf::from("/x/Mine.bloomsettings")
        );
    }
}
