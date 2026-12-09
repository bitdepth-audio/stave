//! Bloom's menu bar (macOS): Bloom, File, Edit, Track, Transport, View,
//! Window and Help, laid out as Live and Studio One lay theirs out.
//!
//! This file is the model — which items each menu holds, the shortcut each
//! shows (from the keymap, so a rebinding shows there too), which are
//! enabled, ticked or retitled ("Undo Add track") — and the queue between
//! AppKit and the window; `mac.rs` builds the native menus from it.
//!
//! A menu item runs its command through the same path as its shortcut: it
//! is queued here and the window's next frame runs it (`app.rs`), on the
//! main thread and never under the studio's lock. Shortcuts themselves
//! still reach the window as key presses (the menus show them but do not
//! take them), so a text field keeps its keys and nothing runs twice; the
//! AppKit-only items (Hide, Minimize, Full Screen…) answer their own.
//!
//! The model is portable and tested everywhere; only `mac.rs` reads most of
//! it, so elsewhere it is unused.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "macos")]
mod mac;
#[cfg(test)]
mod snapshot_test;

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use eframe::egui::{self, Key};

use crate::keys::{Binding, Command, Keymap};

/// The help pages.
pub const HELP_URL: &str = "https://bitdepth.audio/learn/";
/// Where problems are reported (the site; there is no support address yet).
pub const REPORT_URL: &str = "https://bitdepth.audio/";

/// A menu's modifier keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// A shortcut as AppKit shows it: the key equivalent (a lowercase
/// character, or one of AppKit's function-key characters) and modifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key: String,
    pub mods: Mods,
}

/// The menus' standard AppKit actions, which need no Bloom code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Native {
    Hide,
    HideOthers,
    ShowAll,
    Minimize,
    Zoom,
    BringAllToFront,
    FullScreen,
}

impl Native {
    /// The standard macOS shortcut.
    pub fn shortcut(self) -> Option<Shortcut> {
        let key = |k: &str, mods: Mods| {
            Some(Shortcut {
                key: k.into(),
                mods,
            })
        };
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        match self {
            Native::Hide => key("h", cmd),
            Native::HideOthers => key("h", Mods { alt: true, ..cmd }),
            Native::Minimize => key("m", cmd),
            Native::FullScreen => key("f", Mods { ctrl: true, ..cmd }),
            Native::ShowAll | Native::Zoom | Native::BringAllToFront => None,
        }
    }
}

/// One menu entry.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Runs a Bloom command.
    Run(Command, &'static str),
    Native(Native, &'static str),
    Separator,
    Sub(&'static str, Vec<Item>),
    /// File › Open Recent: the recent projects, then Clear Menu.
    Recent,
    /// Bloom › Services (AppKit fills it).
    Services,
}

/// What AppKit is told a menu is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Plain,
    /// The window list goes here.
    Window,
    /// The help search goes here.
    Help,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub title: &'static str,
    pub role: Role,
    pub items: Vec<Item>,
}

/// The title of File › Open Recent.
pub const RECENT_TITLE: &str = "Open Recent";

/// The menu bar. The first menu is the application's (macOS titles it Bloom).
pub fn tree() -> Vec<Menu> {
    use Command as C;
    use Item::{Run, Separator as Sep};
    let menu = |title, items| Menu {
        title,
        role: Role::Plain,
        items,
    };
    vec![
        menu(
            "Bloom",
            vec![
                Run(C::About, "About Bloom"),
                Run(C::CheckForUpdates, "Check for Updates…"),
                Sep,
                Run(C::Settings, "Settings…"),
                Run(C::ExportSettings, "Export Settings…"),
                Run(C::ImportSettings, "Import Settings…"),
                Run(C::ResetSettings, "Reset Settings…"),
                Run(C::RevealSettings, "Reveal Settings Folder in Finder"),
                Sep,
                Run(C::RevealKeyCommands, "Reveal Key Commands File"),
                Item::Sub(
                    "Plug-ins",
                    vec![
                        Run(C::RescanPlugins, "Rescan Plug-ins"),
                        Run(C::RevealPlugins, "Show Plug-in Folder in Finder"),
                    ],
                ),
                Sep,
                Item::Services,
                Sep,
                Item::Native(Native::Hide, "Hide Bloom"),
                Item::Native(Native::HideOthers, "Hide Others"),
                Item::Native(Native::ShowAll, "Show All"),
                Sep,
                Run(C::Quit, "Quit Bloom"),
            ],
        ),
        menu(
            "File",
            vec![
                Run(C::NewProject, "New Project…"),
                Run(C::OpenProject, "Open…"),
                Item::Recent,
                Sep,
                Run(C::SaveProject, "Save"),
                Run(C::SaveProjectAs, "Save As…"),
                Run(C::SaveAsTemplate, "Save as Template…"),
                Run(C::RevertProject, "Revert to Saved…"),
                Sep,
                Run(C::ImportAudio, "Import Audio…"),
                Run(C::Export, "Export Mixdown / Stems…"),
                Sep,
                Run(C::RevealProject, "Reveal Project in Finder"),
                Run(C::RevealBackups, "Open Backup Folder"),
            ],
        ),
        menu(
            "Edit",
            vec![
                Run(C::Undo, "Undo"),
                Run(C::Redo, "Redo"),
                Sep,
                Run(C::Copy, "Copy"),
                Run(C::Paste, "Paste"),
                Run(C::Duplicate, "Duplicate"),
                Run(C::DeleteSelection, "Delete"),
                Sep,
                Run(C::Split, "Split at Start Marker"),
                Run(C::Crossfade, "Crossfade into Next Clip"),
            ],
        ),
        menu(
            "Track",
            vec![
                Run(C::NewAudioTrack, "New Audio Track"),
                Run(C::NewMidiTrack, "New MIDI Track"),
                Run(C::NewReturnTrack, "New Return Track"),
                Sep,
                Run(C::DeleteTrack, "Delete Track"),
                Sep,
                Run(C::BounceTrack, "Bounce in Place"),
                Run(C::FreezeTrack, "Freeze Track"),
            ],
        ),
        menu(
            "Transport",
            vec![
                Run(C::PlayStop, "Play"),
                Run(C::Record, "Record"),
                Sep,
                Run(C::ToggleLoop, "Loop"),
                Run(C::ToggleMetronome, "Metronome"),
                Sep,
                Run(C::AutomationArm, "Automation Arm"),
                Run(C::ReenableAutomation, "Re-enable Automation"),
            ],
        ),
        menu(
            "View",
            vec![
                Run(C::ToggleMixer, "Mixer"),
                Run(C::ToggleBrowser, "Browser"),
                Run(C::Chat, "Chat"),
                Run(C::Develop, "Develop plugins…"),
                Run(C::DrawMode, "Draw Mode"),
                Sep,
                Run(C::CaptureHardware, "Capture Hardware…"),
                Sep,
                Item::Native(Native::FullScreen, "Enter Full Screen"),
            ],
        ),
        Menu {
            title: "Window",
            role: Role::Window,
            items: vec![
                Item::Native(Native::Minimize, "Minimize"),
                Item::Native(Native::Zoom, "Zoom"),
                Item::Separator,
                Item::Native(Native::BringAllToFront, "Bring All to Front"),
            ],
        },
        Menu {
            title: "Help",
            role: Role::Help,
            items: vec![
                Run(C::Help, "Bloom Help"),
                Run(C::ReportProblem, "Report a Problem…"),
                Sep,
                Run(C::RevealCrashReports, "Reveal Crash Reports in Finder"),
            ],
        },
    ]
}

/// Every command a menu runs, in menu order (Clear Menu, in Open Recent, last).
#[cfg(test)]
pub fn commands(menus: &[Menu]) -> Vec<Command> {
    fn walk(items: &[Item], out: &mut Vec<Command>) {
        for i in items {
            match i {
                Item::Run(c, _) => out.push(*c),
                Item::Sub(_, sub) => walk(sub, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for m in menus {
        walk(&m.items, &mut out);
    }
    out.push(Command::ClearRecent);
    out
}

/// The shortcut a binding shows in a menu, if AppKit can show its key.
pub fn shortcut(b: &Binding) -> Option<Shortcut> {
    let ch = |c: u32| char::from_u32(c).map(String::from);
    let key = match b.key {
        Key::Space => Some(" ".into()),
        Key::Backspace => ch(0x08),
        // NSDeleteFunctionKey, the forward delete.
        Key::Delete => ch(0xF728),
        Key::Enter => Some("\r".into()),
        Key::Tab => Some("\t".into()),
        Key::Escape => ch(0x1B),
        Key::ArrowUp => ch(0xF700),
        Key::ArrowDown => ch(0xF701),
        Key::ArrowLeft => ch(0xF702),
        Key::ArrowRight => ch(0xF703),
        Key::Home => ch(0xF729),
        Key::End => ch(0xF72B),
        Key::PageUp => ch(0xF72C),
        Key::PageDown => ch(0xF72D),
        Key::Comma => Some(",".into()),
        Key::Period => Some(".".into()),
        Key::Minus => Some("-".into()),
        Key::Equals => Some("=".into()),
        Key::Plus => Some("+".into()),
        Key::Slash => Some("/".into()),
        Key::Backslash => Some("\\".into()),
        Key::Semicolon => Some(";".into()),
        Key::OpenBracket => Some("[".into()),
        Key::CloseBracket => Some("]".into()),
        Key::Backtick => Some("`".into()),
        k => {
            let name = k.name();
            if let Some(n) = name
                .strip_prefix('F')
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=35).contains(n))
            {
                // NSF1FunctionKey onwards.
                ch(0xF704 + n - 1)
            } else if name.len() == 1 && name.chars().all(|c| c.is_ascii_alphanumeric()) {
                Some(name.to_lowercase())
            } else {
                None
            }
        }
    }?;
    Some(Shortcut {
        key,
        mods: Mods {
            cmd: b.cmd,
            shift: b.shift,
            alt: b.alt,
            ctrl: false,
        },
    })
}

/// The shortcut `keys` shows for `command` in a menu.
pub fn shortcut_for(keys: &Keymap, command: Command) -> Option<Shortcut> {
    keys.binding(command).and_then(shortcut)
}

/// What the menus show that changes as Bloom runs, published by the window each frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub undo: Option<&'static str>,
    pub redo: Option<&'static str>,
    pub playing: bool,
    pub recording: bool,
    pub looping: bool,
    pub metronome: bool,
    pub mixer: bool,
    pub browser: bool,
    pub draw: bool,
    pub auto_arm: bool,
    /// A track is selected.
    pub track: bool,
    /// The selected track is frozen.
    pub frozen: bool,
    /// Unsaved changes.
    pub dirty: bool,
    /// Recent projects other than the open one, newest first (Open Recent
    /// leaves out those no longer there as it opens).
    pub recent: Vec<PathBuf>,
}

impl State {
    pub fn enabled(&self, c: Command) -> bool {
        match c {
            Command::Undo => self.undo.is_some(),
            Command::Redo => self.redo.is_some(),
            Command::RevertProject => self.dirty,
            Command::DeleteTrack | Command::BounceTrack | Command::FreezeTrack => self.track,
            Command::ClearRecent => !self.recent.is_empty(),
            _ => true,
        }
    }

    /// A tick beside the item: `Some(on)` for items that are switches.
    pub fn checked(&self, c: Command) -> Option<bool> {
        match c {
            Command::ToggleLoop => Some(self.looping),
            Command::ToggleMetronome => Some(self.metronome),
            Command::ToggleMixer => Some(self.mixer),
            Command::ToggleBrowser => Some(self.browser),
            Command::DrawMode => Some(self.draw),
            Command::AutomationArm => Some(self.auto_arm),
            _ => None,
        }
    }

    /// The item's title now, from its title in `tree`.
    pub fn title(&self, c: Command, base: &str) -> String {
        match c {
            Command::Undo => self
                .undo
                .map_or_else(|| base.to_string(), |l| format!("Undo {l}")),
            Command::Redo => self
                .redo
                .map_or_else(|| base.to_string(), |l| format!("Redo {l}")),
            Command::PlayStop if self.playing || self.recording => "Stop".into(),
            Command::Record if self.recording => "Stop Recording".into(),
            Command::FreezeTrack if self.frozen => "Unfreeze Track".into(),
            _ => base.to_string(),
        }
    }
}

/// What a menu asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Run(Command),
    OpenRecent(PathBuf),
}

static QUEUE: Mutex<Vec<Action>> = Mutex::new(Vec::new());
static STATE: Mutex<Option<State>> = Mutex::new(None);
static WAKE: OnceLock<egui::Context> = OnceLock::new();

fn queue() -> std::sync::MutexGuard<'static, Vec<Action>> {
    QUEUE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Queue `a` for the window's next frame and wake it.
pub fn send(a: Action) {
    queue().push(a);
    if let Some(ctx) = WAKE.get() {
        ctx.request_repaint();
    }
}

/// What the menus asked for since the last frame.
pub fn take() -> Vec<Action> {
    std::mem::take(&mut *queue())
}

/// Show `s` in the menus (they read it as they open).
pub fn publish(s: State) {
    let mut cur = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cur.as_ref() != Some(&s) {
        *cur = Some(s);
    }
}

/// What the menus show now.
pub fn state() -> State {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

/// Put up the menu bar with `keys`' shortcuts (again, to show a new keymap).
/// Main thread only; elsewhere than macOS there is no menu bar.
pub fn install(ctx: &egui::Context, keys: &Keymap) {
    let _ = WAKE.set(ctx.clone());
    rebuild(keys);
}

/// Build the menu bar again, to show a new keymap's shortcuts.
pub fn rebuild(keys: &Keymap) {
    #[cfg(target_os = "macos")]
    mac::install(&tree(), keys);
    #[cfg(not(target_os = "macos"))]
    let _ = keys;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{KeyEntry, ALL};

    #[test]
    fn every_command_has_exactly_one_menu_item() {
        let listed = commands(&tree());
        for c in ALL {
            assert_eq!(listed.iter().filter(|x| *x == c).count(), 1, "{c:?}");
        }
        assert_eq!(listed.len(), ALL.len());
    }

    #[test]
    fn the_menus_are_where_mac_users_look() {
        let t = tree();
        let titles: Vec<&str> = t.iter().map(|m| m.title).collect();
        assert_eq!(
            titles,
            [
                "Bloom",
                "File",
                "Edit",
                "Track",
                "Transport",
                "View",
                "Window",
                "Help"
            ]
        );
        assert!(t[0].items.contains(&Item::Services));
        assert_eq!(
            t[0].items.last(),
            Some(&Item::Run(Command::Quit, "Quit Bloom")),
            "Quit runs the window's own quit (the unsaved-work question)"
        );
        assert!(t[1].items.contains(&Item::Recent));
        assert_eq!(t.iter().filter(|m| m.role == Role::Window).count(), 1);
        assert_eq!(t.iter().filter(|m| m.role == Role::Help).count(), 1);
    }

    #[test]
    fn public_names_say_bloom() {
        fn walk(items: &[Item]) {
            for i in items {
                let title = match i {
                    Item::Run(_, t) | Item::Native(_, t) => *t,
                    Item::Sub(t, sub) => {
                        walk(sub);
                        t
                    }
                    _ => "",
                };
                assert!(!title.to_lowercase().contains("stave"), "{title}");
                assert!(
                    title.is_empty() || title.chars().next().unwrap().is_uppercase(),
                    "{title}"
                );
            }
        }
        for m in tree() {
            walk(&m.items);
        }
    }

    #[test]
    fn shortcuts_come_from_the_keymap() {
        let keys = Keymap::defaults();
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        assert_eq!(
            shortcut_for(&keys, Command::Settings),
            Some(Shortcut {
                key: ",".into(),
                mods: cmd
            })
        );
        assert_eq!(
            shortcut_for(&keys, Command::NewMidiTrack),
            Some(Shortcut {
                key: "t".into(),
                mods: Mods { shift: true, ..cmd }
            })
        );
        assert_eq!(
            shortcut_for(&keys, Command::NewReturnTrack),
            Some(Shortcut {
                key: "t".into(),
                mods: Mods { alt: true, ..cmd }
            })
        );
        assert_eq!(
            shortcut_for(&keys, Command::PlayStop),
            Some(Shortcut {
                key: " ".into(),
                mods: Mods::default()
            })
        );
        assert_eq!(
            shortcut_for(&keys, Command::DeleteTrack),
            Some(Shortcut {
                key: "\u{8}".into(),
                mods: cmd
            })
        );
        assert_eq!(
            shortcut_for(&keys, Command::Quit),
            Some(Shortcut {
                key: "q".into(),
                mods: cmd
            })
        );
        assert_eq!(shortcut_for(&keys, Command::ExportSettings), None);
        // Every default binding can be shown.
        for b in &keys.bindings {
            assert!(shortcut(b).is_some(), "{:?}", b.command);
        }
        // A rebinding shows in the menu.
        let mine = Keymap::from_entries(&[
            KeyEntry {
                keys: "cmd+shift+e".into(),
                command: Command::Export,
            },
            KeyEntry {
                keys: "f9".into(),
                command: Command::Record,
            },
        ])
        .unwrap();
        assert_eq!(
            shortcut_for(&mine, Command::Export),
            Some(Shortcut {
                key: "e".into(),
                mods: Mods { shift: true, ..cmd }
            })
        );
        assert_eq!(
            shortcut_for(&mine, Command::Record),
            Some(Shortcut {
                key: "\u{F70C}".into(),
                mods: Mods::default()
            })
        );
        assert_eq!(shortcut_for(&mine, Command::Settings), None);
    }

    #[test]
    fn the_standard_mac_shortcuts_do_not_clash_with_the_keymap() {
        let keys = Keymap::defaults();
        for n in [
            Native::Hide,
            Native::HideOthers,
            Native::Minimize,
            Native::FullScreen,
        ] {
            let s = n.shortcut().unwrap();
            assert!(
                keys.bindings.iter().filter_map(shortcut).all(|k| k != s),
                "{n:?}"
            );
        }
    }

    #[test]
    fn items_follow_the_studio() {
        let mut s = State::default();
        assert!(
            !s.enabled(Command::Undo)
                && !s.enabled(Command::RevertProject)
                && !s.enabled(Command::DeleteTrack)
        );
        assert_eq!(s.title(Command::Undo, "Undo"), "Undo");
        s.undo = Some("Add track");
        s.dirty = true;
        s.track = true;
        assert!(
            s.enabled(Command::Undo)
                && s.enabled(Command::RevertProject)
                && s.enabled(Command::BounceTrack)
        );
        assert_eq!(s.title(Command::Undo, "Undo"), "Undo Add track");
        assert_eq!(s.title(Command::PlayStop, "Play"), "Play");
        s.recording = true;
        assert_eq!(s.title(Command::PlayStop, "Play"), "Stop");
        assert_eq!(s.title(Command::Record, "Record"), "Stop Recording");
        s.looping = true;
        assert_eq!(s.checked(Command::ToggleLoop), Some(true));
        assert_eq!(s.checked(Command::Settings), None);
    }

    #[test]
    fn menu_picks_queue_for_the_window() {
        // The queue is process-wide; other tests do not use it.
        let _ = take();
        send(Action::Run(Command::Quit));
        send(Action::OpenRecent(PathBuf::from("/Music/Song")));
        assert_eq!(
            take(),
            vec![
                Action::Run(Command::Quit),
                Action::OpenRecent(PathBuf::from("/Music/Song"))
            ]
        );
        assert!(take().is_empty());
    }
}
