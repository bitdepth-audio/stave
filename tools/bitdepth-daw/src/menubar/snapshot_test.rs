//! The menu bar and the default key map as text: every title, in order,
//! with the key equivalent AppKit is given.

use super::*;
use crate::keys::{default_entries, Keymap};

fn key(s: Option<Shortcut>) -> String {
    let Some(s) = s else { return String::new() };
    let mut out = String::from(" [");
    for (on, name) in [
        (s.mods.ctrl, "ctrl+"),
        (s.mods.alt, "alt+"),
        (s.mods.shift, "shift+"),
        (s.mods.cmd, "cmd+"),
    ] {
        if on {
            out.push_str(name);
        }
    }
    out + &s.key.escape_default().to_string() + "]"
}

fn walk(items: &[Item], depth: usize, keys: &Keymap, out: &mut String) {
    let pad = "  ".repeat(depth);
    for i in items {
        let line = match i {
            Item::Run(c) => format!("{}{} = {c:?}", c.title(), key(shortcut_for(keys, *c))),
            Item::Native(n, t) => format!("{t}{} = AppKit {n:?}", key(n.shortcut())),
            Item::Separator => "---".into(),
            Item::Sub(t, sub) => {
                out.push_str(&format!("{pad}{t} >\n"));
                walk(sub, depth + 1, keys, out);
                continue;
            }
            Item::Recent => format!("{RECENT_TITLE} > (the recent projects, then Clear Menu)"),
            Item::Services => "Services >".into(),
        };
        out.push_str(&format!("{pad}{line}\n"));
    }
}

fn menus(keys: &Keymap) -> String {
    let mut out = String::new();
    for m in tree() {
        out.push_str(&format!("{} [{:?}]\n", m.title, m.role));
        walk(&m.items, 1, keys, &mut out);
    }
    out
}

#[test]
fn the_menu_bar_keeps_its_items_order_and_key_equivalents() {
    let actual = menus(&Keymap::defaults());
    assert_eq!(actual, MENUS, "the menu bar is now:\n{actual}");
}

#[test]
fn the_default_key_map_keeps_its_chords_and_order() {
    let keys = Keymap::defaults();
    let mut actual = String::new();
    for (e, b) in default_entries().iter().zip(&keys.bindings) {
        actual.push_str(&format!("{} = {:?}\n", e.keys, e.command));
        assert_eq!(e.command, b.command);
    }
    assert_eq!(actual, KEYS, "the default key map is now:\n{actual}");
}

const MENUS: &str = r"Bloom [Plain]
  About Bloom = About
  Check for Updates… = CheckForUpdates
  ---
  Settings… [cmd+,] = Settings
  Export Settings… = ExportSettings
  Import Settings… = ImportSettings
  Reset Settings… = ResetSettings
  Reveal Settings Folder in Finder = RevealSettings
  ---
  Reveal Key Commands File = RevealKeyCommands
  Plug-ins >
    Rescan Plug-ins = RescanPlugins
    Show Plug-in Folder in Finder = RevealPlugins
  ---
  Services >
  ---
  Hide Bloom [cmd+h] = AppKit Hide
  Hide Others [alt+cmd+h] = AppKit HideOthers
  Show All = AppKit ShowAll
  ---
  Quit Bloom [cmd+q] = Quit
File [Plain]
  New Project… [cmd+n] = NewProject
  Open… [cmd+o] = OpenProject
  Open Recent > (the recent projects, then Clear Menu)
  ---
  Save [cmd+s] = SaveProject
  Save As… [shift+cmd+s] = SaveProjectAs
  Collect and Save As… = CollectProject
  Save as Template… = SaveAsTemplate
  Revert to Saved… = RevertProject
  ---
  Import Audio… = ImportAudio
  Import Ableton Live Set… = ImportAls
  Export Mixdown / Stems… [shift+cmd+r] = Export
  Export MIDI… = ExportMidi
  Import DAWproject… = ImportDawproject
  Export DAWproject… = ExportDawproject
  ---
  Reveal Project in Finder = RevealProject
  Open Backup Folder = RevealBackups
Edit [Plain]
  Undo [cmd+z] = Undo
  Redo [shift+cmd+z] = Redo
  ---
  Copy [cmd+c] = Copy
  Paste [cmd+v] = Paste
  Duplicate [cmd+d] = Duplicate
  Delete [\u{8}] = DeleteSelection
  ---
  Split at Start Marker [cmd+e] = Split
  Crossfade into Next Clip [alt+cmd+f] = Crossfade
Track [Plain]
  New Audio Track [cmd+t] = NewAudioTrack
  New MIDI Track [shift+cmd+t] = NewMidiTrack
  New Return Track [alt+cmd+t] = NewReturnTrack
  New Track from Preset >
    Guitar Rig = NewGuitarRig
    Bass Rig = NewBassRig
  ---
  Delete Track [cmd+\u{8}] = DeleteTrack
  ---
  Group Tracks [cmd+g] = GroupTracks
  Ungroup Tracks [shift+cmd+g] = UngroupTracks
  ---
  Bounce in Place [cmd+b] = BounceTrack
  Freeze Track [shift+cmd+f] = FreezeTrack
Transport [Plain]
  Play [ ] = PlayStop
  Record [r] = Record
  ---
  Loop = ToggleLoop
  Metronome = ToggleMetronome
  ---
  Automation Arm = AutomationArm
  Re-enable Automation = ReenableAutomation
View [Plain]
  Mixer [alt+cmd+m] = ToggleMixer
  Browser [alt+cmd+b] = ToggleBrowser
  Chat [cmd+k] = Chat
  Develop plugins… [alt+cmd+d] = Develop
  Draw Mode [b] = DrawMode
  ---
  Capture Hardware… [shift+cmd+k] = CaptureHardware
  ---
  Enter Full Screen [ctrl+cmd+f] = AppKit FullScreen
Window [Window]
  Minimize [cmd+m] = AppKit Minimize
  Zoom = AppKit Zoom
  ---
  Bring All to Front = AppKit BringAllToFront
Help [Help]
  Bloom Help = Help
  Report a Problem… = ReportProblem
  ---
  Reveal Crash Reports in Finder = RevealCrashReports
";

const KEYS: &str = "\
cmd+t = NewAudioTrack
cmd+shift+t = NewMidiTrack
cmd+alt+t = NewReturnTrack
space = PlayStop
r = Record
cmd+backspace = DeleteTrack
cmd+comma = Settings
cmd+shift+k = CaptureHardware
cmd+k = Chat
cmd+alt+f = Crossfade
b = DrawMode
cmd+z = Undo
cmd+shift+z = Redo
cmd+e = Split
cmd+d = Duplicate
cmd+c = Copy
cmd+v = Paste
backspace = DeleteSelection
delete = DeleteSelection
cmd+alt+m = ToggleMixer
cmd+n = NewProject
cmd+o = OpenProject
cmd+s = SaveProject
cmd+shift+s = SaveProjectAs
cmd+alt+b = ToggleBrowser
cmd+shift+r = Export
cmd+b = BounceTrack
cmd+shift+f = FreezeTrack
cmd+g = GroupTracks
cmd+shift+g = UngroupTracks
cmd+q = Quit
cmd+alt+d = Develop
cmd+u = Quantize
";
