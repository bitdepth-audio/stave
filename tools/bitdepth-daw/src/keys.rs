//! Keyboard commands. The keymap is data — a list of ("cmd+shift+t",
//! Command) pairs parsed into bindings. `DEFAULTS` is the keymap unless
//! this Mac's settings folder holds `keymap.json` (the same pairs, as
//! `{"bindings": [{"keys": "cmd+t", "command": "NewAudioTrack"}, …]}`),
//! which replaces it whole; Bloom › Reveal Key Commands File writes the
//! defaults there to start from. It is read at launch (and when settings
//! are imported or reset).
//!
//! `cmd` is ⌘ on macOS and Ctrl elsewhere (egui's `command` modifier).
//! A binding matches only its exact modifiers, so ⌘T and ⌘⇧T never
//! shadow each other.

use std::path::{Path, PathBuf};

use eframe::egui::{Event, InputState, Key, Modifiers};
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Command {
    NewAudioTrack,
    NewMidiTrack,
    NewReturnTrack,
    PlayStop,
    Record,
    DeleteTrack,
    Settings,
    CaptureHardware,
    Crossfade,
    Quit,
    DrawMode,
    AutomationArm,
    ReenableAutomation,
    Undo,
    Redo,
    Split,
    Duplicate,
    Copy,
    Paste,
    DeleteSelection,
    ToggleMixer,
    NewProject,
    OpenProject,
    SaveProject,
    SaveProjectAs,
    SaveAsTemplate,
    ToggleBrowser,
    Export,
    BounceTrack,
    FreezeTrack,
    About,
    CheckForUpdates,
    Develop,
    Chat,
    ToggleLoop,
    ToggleMetronome,
    ImportAudio,
    RevertProject,
    RevealProject,
    RevealBackups,
    ClearRecent,
    RescanPlugins,
    RevealPlugins,
    ExportSettings,
    ImportSettings,
    ResetSettings,
    RevealSettings,
    RevealKeyCommands,
    Help,
    ReportProblem,
    RevealCrashReports,
}

impl Command {
    pub fn title(self) -> &'static str {
        match self {
            Command::NewAudioTrack => "New audio track",
            Command::NewMidiTrack => "New MIDI track",
            Command::NewReturnTrack => "New return track",
            Command::PlayStop => "Play / stop",
            Command::Record => "Record",
            Command::DeleteTrack => "Delete selected track",
            Command::Settings => "Audio settings",
            Command::CaptureHardware => "Capture hardware",
            Command::Crossfade => "Crossfade into the next clip",
            Command::Quit => "Quit Bloom",
            Command::DrawMode => "Draw mode",
            Command::AutomationArm => "Automation arm",
            Command::ReenableAutomation => "Re-enable automation",
            Command::Undo => "Undo",
            Command::Redo => "Redo",
            Command::Split => "Split clips at the start marker",
            Command::Duplicate => "Duplicate clips",
            Command::Copy => "Copy",
            Command::Paste => "Paste at the start marker",
            Command::DeleteSelection => "Delete the selection",
            Command::ToggleMixer => "Show / hide the mixer",
            Command::NewProject => "New project…",
            Command::OpenProject => "Open project…",
            Command::SaveProject => "Save",
            Command::SaveProjectAs => "Save as…",
            Command::SaveAsTemplate => "Save as template…",
            Command::ToggleBrowser => "Show / hide the browser",
            Command::Export => "Export…",
            Command::BounceTrack => "Bounce selected track in place",
            Command::FreezeTrack => "Freeze / unfreeze selected track",
            Command::About => "About Bloom",
            Command::CheckForUpdates => "Check for updates…",
            Command::Develop => "Develop plugins…",
            Command::Chat => "Chat",
            Command::ToggleLoop => "Loop on / off",
            Command::ToggleMetronome => "Metronome on / off",
            Command::ImportAudio => "Import audio…",
            Command::RevertProject => "Revert to saved…",
            Command::RevealProject => "Reveal the project in Finder",
            Command::RevealBackups => "Open the backup folder",
            Command::ClearRecent => "Clear Open Recent",
            Command::RescanPlugins => "Rescan plug-ins",
            Command::RevealPlugins => "Show the plug-in folder",
            Command::ExportSettings => "Export settings…",
            Command::ImportSettings => "Import settings…",
            Command::ResetSettings => "Reset settings…",
            Command::RevealSettings => "Reveal the settings folder",
            Command::RevealKeyCommands => "Reveal the key commands file",
            Command::Help => "Bloom help",
            Command::ReportProblem => "Report a problem",
            Command::RevealCrashReports => "Reveal crash reports",
        }
    }
}

/// Every command, in declaration order.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // the macOS menu bar's
pub const ALL: &[Command] = &[
    Command::Chat,
    Command::Develop,
    Command::NewAudioTrack,
    Command::NewMidiTrack,
    Command::NewReturnTrack,
    Command::PlayStop,
    Command::Record,
    Command::DeleteTrack,
    Command::Settings,
    Command::CaptureHardware,
    Command::Crossfade,
    Command::Quit,
    Command::DrawMode,
    Command::AutomationArm,
    Command::ReenableAutomation,
    Command::Undo,
    Command::Redo,
    Command::Split,
    Command::Duplicate,
    Command::Copy,
    Command::Paste,
    Command::DeleteSelection,
    Command::ToggleMixer,
    Command::NewProject,
    Command::OpenProject,
    Command::SaveProject,
    Command::SaveProjectAs,
    Command::SaveAsTemplate,
    Command::ToggleBrowser,
    Command::Export,
    Command::BounceTrack,
    Command::FreezeTrack,
    Command::About,
    Command::CheckForUpdates,
    Command::ToggleLoop,
    Command::ToggleMetronome,
    Command::ImportAudio,
    Command::RevertProject,
    Command::RevealProject,
    Command::RevealBackups,
    Command::ClearRecent,
    Command::RescanPlugins,
    Command::RevealPlugins,
    Command::ExportSettings,
    Command::ImportSettings,
    Command::ResetSettings,
    Command::RevealSettings,
    Command::RevealKeyCommands,
    Command::Help,
    Command::ReportProblem,
    Command::RevealCrashReports,
];

pub const DEFAULTS: &[(&str, Command)] = &[
    ("cmd+t", Command::NewAudioTrack),
    ("cmd+shift+t", Command::NewMidiTrack),
    ("cmd+alt+t", Command::NewReturnTrack),
    ("space", Command::PlayStop),
    ("r", Command::Record),
    ("cmd+backspace", Command::DeleteTrack),
    ("cmd+comma", Command::Settings),
    ("cmd+shift+k", Command::CaptureHardware),
    ("cmd+k", Command::Chat),
    ("cmd+alt+f", Command::Crossfade),
    ("b", Command::DrawMode),
    ("cmd+z", Command::Undo),
    ("cmd+shift+z", Command::Redo),
    ("cmd+e", Command::Split),
    ("cmd+d", Command::Duplicate),
    ("cmd+c", Command::Copy),
    ("cmd+v", Command::Paste),
    ("backspace", Command::DeleteSelection),
    ("delete", Command::DeleteSelection),
    ("cmd+alt+m", Command::ToggleMixer),
    ("cmd+n", Command::NewProject),
    ("cmd+o", Command::OpenProject),
    ("cmd+s", Command::SaveProject),
    ("cmd+shift+s", Command::SaveProjectAs),
    ("cmd+alt+b", Command::ToggleBrowser),
    ("cmd+shift+r", Command::Export),
    ("cmd+b", Command::BounceTrack),
    ("cmd+shift+f", Command::FreezeTrack),
    ("cmd+q", Command::Quit),
    ("cmd+alt+d", Command::Develop),
];

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Binding {
    pub key: Key,
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub command: Command,
}

impl Binding {
    /// Parse "cmd+shift+t" style chords.
    pub fn parse(chord: &str, command: Command) -> Result<Self, String> {
        let mut b = Binding {
            key: Key::Escape,
            cmd: false,
            shift: false,
            alt: false,
            command,
        };
        let mut key = None;
        for part in chord.split('+').map(|p| p.trim().to_lowercase()) {
            match part.as_str() {
                "cmd" | "ctrl" => b.cmd = true,
                "shift" => b.shift = true,
                "alt" | "opt" | "option" => b.alt = true,
                k => {
                    let capitalized: String = k
                        .chars()
                        .take(1)
                        .flat_map(char::to_uppercase)
                        .chain(k.chars().skip(1))
                        .collect();
                    let found =
                        Key::from_name(&capitalized).or_else(|| Key::from_name(&k.to_uppercase()));
                    key = Some(found.ok_or_else(|| format!("unknown key `{k}` in `{chord}`"))?);
                }
            }
        }
        b.key = key.ok_or_else(|| format!("no key in `{chord}`"))?;
        Ok(b)
    }

    fn matches(&self, key: Key, m: Modifiers) -> bool {
        self.key == key && self.cmd == m.command && self.shift == m.shift && self.alt == m.alt
    }

    /// Plain keys (no ⌘) give way to text fields; chords always fire.
    pub fn plain(&self) -> bool {
        !self.cmd && !self.alt
    }

    /// Plain keys, and the chords a text field answers itself (⌘Z, ⌘⇧Z,
    /// ⌘A/C/V/X, ⌘⌫): these wait while one has focus, so typing in a
    /// name or the chat never undoes, pastes clips or deletes a track.
    pub fn yields_to_text(&self) -> bool {
        self.plain()
            || (self.cmd
                && !self.alt
                && matches!(
                    self.key,
                    Key::Z | Key::A | Key::C | Key::V | Key::X | Key::Backspace
                ))
    }

    /// "⌘⇧T" on macOS, "Ctrl+Shift+T" elsewhere.
    pub fn label(&self) -> String {
        let key = match self.key {
            Key::Space => "Space".to_string(),
            Key::Comma => ",".to_string(),
            Key::Backspace => {
                if cfg!(target_os = "macos") {
                    "⌫".into()
                } else {
                    "Backspace".into()
                }
            }
            k => k.name().to_string(),
        };
        if cfg!(target_os = "macos") {
            // The bundled font has ⌘ but not ⇧ or ⌥, so those are spelled out.
            format!(
                "{}{}{}{key}",
                if self.alt { "Opt+" } else { "" },
                if self.shift { "Shift+" } else { "" },
                if self.cmd { "⌘" } else { "" }
            )
        } else {
            let mut s = String::new();
            for (on, n) in [
                (self.cmd, "Ctrl+"),
                (self.alt, "Alt+"),
                (self.shift, "Shift+"),
            ] {
                if on {
                    s.push_str(n);
                }
            }
            s + &key
        }
    }
}

#[derive(Debug)]
pub struct Keymap {
    pub bindings: Vec<Binding>,
}

/// One line of `keymap.json`: a chord and the command it runs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KeyEntry {
    pub keys: String,
    pub command: Command,
}

/// `keymap.json` as written.
#[derive(Serialize, Deserialize)]
struct KeyFile {
    bindings: Vec<KeyEntry>,
}

/// This Mac's keymap file (it may not exist: then the defaults are the keymap).
pub fn path() -> PathBuf {
    crate::projects::support().join("keymap.json")
}

/// The default keymap as file entries.
pub fn default_entries() -> Vec<KeyEntry> {
    DEFAULTS
        .iter()
        .map(|(k, c)| KeyEntry {
            keys: (*k).to_string(),
            command: *c,
        })
        .collect()
}

/// Parse and check a keymap file's bytes: every chord must parse and none may be bound twice.
pub fn parse_file(bytes: &[u8]) -> Result<Vec<KeyEntry>, String> {
    let file: KeyFile = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Keymap::from_entries(&file.bindings)?;
    Ok(file.bindings)
}

/// The keymap file's bytes for `entries`.
pub fn file_bytes(entries: &[KeyEntry]) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(&KeyFile {
        bindings: entries.to_vec(),
    })
    .map_err(|e| e.to_string())
}

/// The entries in the keymap file at `path`: `None` when there is none, an
/// error when it is there but cannot be used.
pub fn read_file(path: &Path) -> Result<Option<Vec<KeyEntry>>, String> {
    match std::fs::read(path) {
        Ok(b) => parse_file(&b)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("could not read {}: {e}", path.display())),
    }
}

impl Keymap {
    pub fn defaults() -> Self {
        Keymap {
            bindings: DEFAULTS
                .iter()
                .map(|(c, k)| Binding::parse(c, *k).expect("default keymap parses"))
                .collect(),
        }
    }

    /// A keymap from file entries; a chord that does not parse, or one bound twice, is refused.
    pub fn from_entries(entries: &[KeyEntry]) -> Result<Self, String> {
        let mut bindings: Vec<Binding> = Vec::with_capacity(entries.len());
        for e in entries {
            let b = Binding::parse(&e.keys, e.command)?;
            if let Some(other) = bindings
                .iter()
                .find(|o| (o.key, o.cmd, o.shift, o.alt) == (b.key, b.cmd, b.shift, b.alt))
            {
                return Err(format!(
                    "`{}` is bound to both {:?} and {:?}",
                    e.keys, other.command, b.command
                ));
            }
            bindings.push(b);
        }
        Ok(Keymap { bindings })
    }

    /// This Mac's keymap: its file's, else the defaults.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load() -> (Keymap, Option<String>) {
        Self::load_from(&path())
    }

    #[cfg(target_arch = "wasm32")]
    pub fn load() -> (Keymap, Option<String>) {
        (Keymap::defaults(), None)
    }

    /// The keymap in the file at `path`, else the defaults. A file that
    /// cannot be used must not keep Bloom from starting: it is set aside
    /// (`keymap.json.unreadable`), the defaults are used, and why is returned.
    pub fn load_from(path: &Path) -> (Keymap, Option<String>) {
        match read_file(path) {
            Ok(Some(entries)) => match Keymap::from_entries(&entries) {
                Ok(k) => (k, None),
                Err(e) => (Keymap::defaults(), Some(e)),
            },
            Ok(None) => (Keymap::defaults(), None),
            Err(e) => {
                let aside = path.with_extension("json.unreadable");
                let _ = std::fs::rename(path, &aside);
                (Keymap::defaults(), Some(format!("your key commands could not be read ({e}), so the defaults are in use; the old file is {}", aside.display())))
            }
        }
    }

    /// The first binding for `command`, if it has one.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // the macOS menu bar's
    pub fn binding(&self, command: Command) -> Option<&Binding> {
        self.bindings.iter().find(|b| b.command == command)
    }

    pub fn label(&self, command: Command) -> String {
        self.bindings
            .iter()
            .find(|b| b.command == command)
            .map(Binding::label)
            .unwrap_or_default()
    }

    /// The commands pressed this frame. `typing`: a text field has focus.
    pub fn pressed(&self, input: &InputState, typing: bool) -> Vec<Command> {
        let mut out = Vec::new();
        for e in &input.events {
            if let Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } = e
            {
                if let Some(b) = self.bindings.iter().find(|b| b.matches(*key, *modifiers)) {
                    if !(typing && b.yields_to_text()) {
                        out.push(b.command);
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_and_match_exactly() {
        let km = Keymap::defaults();
        let cmd = Modifiers {
            command: true,
            mac_cmd: true,
            ..Default::default()
        };
        let cmd_shift = Modifiers { shift: true, ..cmd };
        let hit = |m| {
            km.bindings
                .iter()
                .find(|b| b.matches(Key::T, m))
                .map(|b| b.command)
        };
        assert_eq!(hit(cmd), Some(Command::NewAudioTrack));
        assert_eq!(hit(cmd_shift), Some(Command::NewMidiTrack));
        assert_eq!(hit(Modifiers::default()), None);
    }

    fn press(key: Key, modifiers: Modifiers) -> InputState {
        let mut i = InputState::default();
        i.events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        i
    }

    #[test]
    fn cmd_k_toggles_the_chat_even_while_typing_in_it() {
        let km = Keymap::defaults();
        let cmd = Modifiers {
            command: true,
            mac_cmd: true,
            ..Default::default()
        };
        assert_eq!(km.pressed(&press(Key::K, cmd), false), vec![Command::Chat]);
        assert_eq!(km.pressed(&press(Key::K, cmd), true), vec![Command::Chat]);
        assert_eq!(
            km.pressed(&press(Key::K, Modifiers { shift: true, ..cmd }), false),
            vec![Command::CaptureHardware]
        );
        assert_eq!(
            km.label(Command::Chat),
            if cfg!(target_os = "macos") {
                "⌘K"
            } else {
                "Ctrl+K"
            }
        );
    }

    #[test]
    fn typing_keeps_plain_keys_and_editing_chords_from_the_session() {
        let km = Keymap::defaults();
        let cmd = Modifiers {
            command: true,
            mac_cmd: true,
            ..Default::default()
        };
        for (key, m) in [
            (Key::Space, Modifiers::NONE),
            (Key::R, Modifiers::NONE),
            (Key::B, Modifiers::NONE),
            (Key::Backspace, Modifiers::NONE),
            (Key::Z, cmd),
            (Key::V, cmd),
            (Key::Backspace, cmd),
        ] {
            assert_eq!(
                km.pressed(&press(key, m), true),
                vec![],
                "{key:?} {m:?} while typing"
            );
            assert_eq!(
                km.pressed(&press(key, m), false).len(),
                1,
                "{key:?} {m:?} otherwise"
            );
        }
        // Other chords still work from a text field.
        assert_eq!(
            km.pressed(&press(Key::S, cmd), true),
            vec![Command::SaveProject]
        );
    }

    #[test]
    fn the_keymap_file_round_trips_and_refuses_clashes() {
        let entries = default_entries();
        let back = parse_file(&file_bytes(&entries).unwrap()).unwrap();
        assert_eq!(back, entries);
        let km = Keymap::from_entries(&back).unwrap();
        assert_eq!(
            km.label(Command::Settings),
            Keymap::defaults().label(Command::Settings)
        );
        let clash = vec![
            KeyEntry {
                keys: "cmd+t".into(),
                command: Command::NewAudioTrack,
            },
            KeyEntry {
                keys: "CMD+T".into(),
                command: Command::Record,
            },
        ];
        assert!(Keymap::from_entries(&clash)
            .unwrap_err()
            .contains("bound to both"));
        assert!(
            parse_file(br#"{"bindings":[{"keys":"cmd+t","command":"NoSuchCommand"}]}"#).is_err()
        );
        assert!(parse_file(br#"{"bindings":[{"keys":"cmd+nope","command":"Record"}]}"#).is_err());
        assert!(parse_file(b"not json").is_err());
    }

    #[test]
    fn a_rebound_command_changes_its_binding_and_a_bad_file_is_set_aside() {
        let dir = crate::projects::scratch("keymap-file");
        let file = dir.join("keymap.json");
        let mut entries = default_entries();
        entries.retain(|e| e.command != Command::Export);
        entries.push(KeyEntry {
            keys: "cmd+alt+e".into(),
            command: Command::Export,
        });
        std::fs::write(&file, file_bytes(&entries).unwrap()).unwrap();
        let (km, problem) = Keymap::load_from(&file);
        assert!(problem.is_none());
        assert_eq!(
            km.binding(Command::Export)
                .map(|b| (b.key, b.cmd, b.alt, b.shift)),
            Some((Key::E, true, true, false))
        );
        std::fs::write(&file, b"{").unwrap();
        let (km, problem) = Keymap::load_from(&file);
        assert!(problem.unwrap().contains("could not be read"));
        assert_eq!(km.bindings.len(), DEFAULTS.len());
        assert!(!file.exists() && file.with_extension("json.unreadable").exists());
        assert!(Keymap::load_from(&dir.join("missing.json")).1.is_none());
    }

    #[test]
    fn every_command_is_listed_once() {
        for (i, c) in ALL.iter().enumerate() {
            assert!(!ALL[..i].contains(c), "{c:?} twice");
            assert!(!c.title().is_empty());
        }
        for (_, c) in DEFAULTS {
            assert!(ALL.contains(c));
        }
    }

    #[test]
    fn bad_chords_are_rejected() {
        assert!(Binding::parse("cmd+shift", Command::Record).is_err());
        assert!(Binding::parse("cmd+nope", Command::Record).is_err());
    }
}
