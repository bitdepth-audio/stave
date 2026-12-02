//! Keyboard commands. The keymap is data — a list of ("cmd+shift+t",
//! Command) pairs parsed into bindings — so a user keymap file can replace
//! or extend `DEFAULTS` later without touching the window code.
//!
//! `cmd` is ⌘ on macOS and Ctrl elsewhere (egui's `command` modifier).
//! A binding matches only its exact modifiers, so ⌘T and ⌘⇧T never
//! shadow each other.

use eframe::egui::{Event, InputState, Key, Modifiers};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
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
        }
    }
}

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
        let mut b = Binding { key: Key::Escape, cmd: false, shift: false, alt: false, command };
        let mut key = None;
        for part in chord.split('+').map(|p| p.trim().to_lowercase()) {
            match part.as_str() {
                "cmd" | "ctrl" => b.cmd = true,
                "shift" => b.shift = true,
                "alt" | "opt" | "option" => b.alt = true,
                k => {
                    let capitalized: String = k.chars().take(1).flat_map(char::to_uppercase).chain(k.chars().skip(1)).collect();
                    let found = Key::from_name(&capitalized).or_else(|| Key::from_name(&k.to_uppercase()));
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
        self.plain() || (self.cmd && !self.alt && matches!(self.key, Key::Z | Key::A | Key::C | Key::V | Key::X | Key::Backspace))
    }

    /// "⌘⇧T" on macOS, "Ctrl+Shift+T" elsewhere.
    pub fn label(&self) -> String {
        let key = match self.key {
            Key::Space => "Space".to_string(),
            Key::Comma => ",".to_string(),
            Key::Backspace => if cfg!(target_os = "macos") { "⌫".into() } else { "Backspace".into() },
            k => k.name().to_string(),
        };
        if cfg!(target_os = "macos") {
            // The bundled font has ⌘ but not ⇧ or ⌥, so those are spelled out.
            format!("{}{}{}{key}", if self.alt { "Opt+" } else { "" }, if self.shift { "Shift+" } else { "" }, if self.cmd { "⌘" } else { "" })
        } else {
            let mut s = String::new();
            for (on, n) in [(self.cmd, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
                if on {
                    s.push_str(n);
                }
            }
            s + &key
        }
    }
}

pub struct Keymap {
    pub bindings: Vec<Binding>,
}

impl Keymap {
    pub fn defaults() -> Self {
        Keymap { bindings: DEFAULTS.iter().map(|(c, k)| Binding::parse(c, *k).expect("default keymap parses")).collect() }
    }

    pub fn label(&self, command: Command) -> String {
        self.bindings.iter().find(|b| b.command == command).map(Binding::label).unwrap_or_default()
    }

    /// The commands pressed this frame. `typing`: a text field has focus.
    pub fn pressed(&self, input: &InputState, typing: bool) -> Vec<Command> {
        let mut out = Vec::new();
        for e in &input.events {
            if let Event::Key { key, pressed: true, repeat: false, modifiers, .. } = e {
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
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        let cmd_shift = Modifiers { shift: true, ..cmd };
        let hit = |m| km.bindings.iter().find(|b| b.matches(Key::T, m)).map(|b| b.command);
        assert_eq!(hit(cmd), Some(Command::NewAudioTrack));
        assert_eq!(hit(cmd_shift), Some(Command::NewMidiTrack));
        assert_eq!(hit(Modifiers::default()), None);
    }

    fn press(key: Key, modifiers: Modifiers) -> InputState {
        let mut i = InputState::default();
        i.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        i
    }

    #[test]
    fn cmd_k_toggles_the_chat_even_while_typing_in_it() {
        let km = Keymap::defaults();
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        assert_eq!(km.pressed(&press(Key::K, cmd), false), vec![Command::Chat]);
        assert_eq!(km.pressed(&press(Key::K, cmd), true), vec![Command::Chat]);
        assert_eq!(km.pressed(&press(Key::K, Modifiers { shift: true, ..cmd }), false), vec![Command::CaptureHardware]);
        assert_eq!(km.label(Command::Chat), if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl+K" });
    }

    #[test]
    fn typing_keeps_plain_keys_and_editing_chords_from_the_session() {
        let km = Keymap::defaults();
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        for (key, m) in [(Key::Space, Modifiers::NONE), (Key::R, Modifiers::NONE), (Key::B, Modifiers::NONE), (Key::Backspace, Modifiers::NONE), (Key::Z, cmd), (Key::V, cmd), (Key::Backspace, cmd)] {
            assert_eq!(km.pressed(&press(key, m), true), vec![], "{key:?} {m:?} while typing");
            assert_eq!(km.pressed(&press(key, m), false).len(), 1, "{key:?} {m:?} otherwise");
        }
        // Other chords still work from a text field.
        assert_eq!(km.pressed(&press(Key::S, cmd), true), vec![Command::SaveProject]);
    }

    #[test]
    fn bad_chords_are_rejected() {
        assert!(Binding::parse("cmd+shift", Command::Record).is_err());
        assert!(Binding::parse("cmd+nope", Command::Record).is_err());
    }
}
