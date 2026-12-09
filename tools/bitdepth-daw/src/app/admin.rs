//! The menu bar's housekeeping: settings export, import and reset (the
//! file format and its checks are `settings_file.rs`), the key commands
//! file, rescanning plug-ins, and the folders and pages Bloom shows in
//! Finder or the browser.

use std::sync::mpsc;

use eframe::egui::{self, RichText};

use crate::browser::Browser;
use crate::keys::{self, Command, Keymap};
use crate::prefs::Prefs;
use crate::settings_file::{self, Bundle, EXTENSION};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

#[derive(Default)]
pub struct Admin {
    /// "Reset settings?" is up.
    resetting: bool,
    /// A plug-in rescan running on its own thread.
    scan: Option<mpsc::Receiver<Vec<bitdepth_plugins::PluginInfo>>>,
}

/// The commands `Admin` runs.
pub fn handles(c: Command) -> bool {
    matches!(
        c,
        Command::ExportSettings
            | Command::ImportSettings
            | Command::ResetSettings
            | Command::RevealSettings
            | Command::RevealKeyCommands
            | Command::RescanPlugins
            | Command::RevealPlugins
            | Command::Help
            | Command::ReportProblem
            | Command::RevealCrashReports
    )
}

/// What the window holds that settings change.
pub struct Held<'a> {
    pub keys: &'a mut Keymap,
    pub browser: &'a mut Browser,
}

impl Admin {
    /// A dialog of its own is up.
    pub fn asking(&self) -> bool {
        self.resetting
    }

    /// Run `c`; returns a note for the status line.
    pub fn run(
        &mut self,
        c: Command,
        s: &Snapshot,
        st: &Shared,
        held: Held<'_>,
    ) -> Result<Option<String>, String> {
        match c {
            Command::ExportSettings => export(st),
            Command::ImportSettings => {
                let Some(src) = crate::finder::FileDialog::new()
                    .set_title("Import Settings")
                    .add_filter("Bloom settings", &[EXTENSION])
                    .pick_file()
                else {
                    return Ok(None);
                };
                let bytes = std::fs::read(&src)
                    .map_err(|e| format!("could not read {}: {e}", src.display()))?;
                let new = Bundle::parse(&bytes)
                    .map_err(|e| format!("{} was not imported: {e}", src.display()))?;
                let kept = replace(s, st, new.prefs, new.keymap, held)?;
                Ok(Some(format!(
                    "Settings imported from {} (the previous ones are kept in {})",
                    src.display(),
                    kept.display()
                )))
            }
            Command::ResetSettings => {
                busy(s)?;
                self.resetting = true;
                Ok(None)
            }
            Command::RevealSettings => {
                crate::finder::open_folder(&crate::projects::support()).map(|()| None)
            }
            Command::RevealKeyCommands => {
                let path = keys::path();
                if !path.exists() {
                    settings_file::write_keymap(&path, Some(&keys::default_entries()))?;
                }
                crate::finder::reveal(&path)?;
                Ok(Some(
                    "Key commands are in keymap.json: Bloom reads it when it starts".into(),
                ))
            }
            Command::RescanPlugins => {
                if self.scan.is_some() {
                    return Ok(Some("Already rescanning plug-ins".into()));
                }
                let (tx, rx) = mpsc::channel();
                std::thread::Builder::new()
                    .name("bloom-plugin-scan".into())
                    .spawn(move || {
                        let _ = tx.send(bitdepth_plugins::scan());
                    })
                    .map_err(|e| format!("could not rescan plug-ins: {e}"))?;
                self.scan = Some(rx);
                Ok(Some("Rescanning plug-ins…".into()))
            }
            Command::RevealPlugins => {
                crate::finder::open_folder(&crate::projects::home().join("Library/Audio/Plug-Ins"))
                    .map(|()| None)
            }
            Command::Help => crate::finder::open_url(crate::menubar::HELP_URL).map(|()| None),
            Command::ReportProblem => {
                crate::finder::open_url(crate::menubar::REPORT_URL).map(|()| None)
            }
            Command::RevealCrashReports => {
                crate::finder::open_folder(&crate::crash::dir()).map(|()| None)
            }
            _ => Ok(None),
        }
    }

    /// Once a frame: a finished rescan. Returns a note for the status line.
    pub fn poll(&mut self, st: &Shared, browser: &mut Browser) -> Option<String> {
        let rx = self.scan.as_ref()?;
        match rx.try_recv() {
            Ok(found) => {
                self.scan = None;
                let n = found.len();
                studio::set_catalog(st, found);
                browser.reload();
                Some(format!("Found {n} plug-ins"))
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.scan = None;
                Some("the plug-in rescan stopped before it finished".into())
            }
        }
    }

    /// "Reset settings?" while it is up; returns a note or error for the status line.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        s: &Snapshot,
        st: &Shared,
        held: Held<'_>,
    ) -> Option<String> {
        if !self.resetting {
            return None;
        }
        let mut out = None;
        let mut reset = false;
        egui::Window::new("Reset Settings").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, -40.0]).show(ctx, |ui| {
            ui.label("Put this Mac's settings and key commands back to Bloom's defaults?");
            ui.label(RichText::new("The audio devices, I/O setups, library folders and key commands go back to the defaults. Projects and Open Recent are not touched; the current settings are kept in Settings Backups.").color(DIM));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Reset").clicked() {
                    reset = true;
                    self.resetting = false;
                }
                if ui.button("Cancel").clicked() {
                    self.resetting = false;
                }
            });
        });
        if reset {
            out = Some(match replace(s, st, Prefs::fresh(), None, held) {
                Ok(kept) => format!(
                    "Settings reset to the defaults (the previous ones are kept in {})",
                    kept.display()
                ),
                Err(e) => e,
            });
        }
        out
    }
}

/// Settings changes wait for the transport: a take must not be cut.
fn busy(s: &Snapshot) -> Result<(), String> {
    if s.activity.is_idle() {
        Ok(())
    } else {
        Err(format!("stop first: Bloom is {}", s.activity.as_str()))
    }
}

fn export(st: &Shared) -> Result<Option<String>, String> {
    let current = Bundle::new(&studio::settings(st), settings_file::current_keymap()?);
    let Some(dest) = crate::finder::FileDialog::new()
        .set_title("Export Settings")
        .set_file_name(format!("Bloom Settings.{EXTENSION}"))
        .add_filter("Bloom settings", &[EXTENSION])
        .save_file()
    else {
        return Ok(None);
    };
    let dest = settings_file::with_extension(dest);
    crate::projects::atomic::write(&dest, &current.to_bytes()?)?;
    Ok(Some(format!("Settings exported to {}", dest.display())))
}

/// Replace this Mac's settings and key commands with checked ones, after
/// keeping the current ones in Settings Backups; returns that backup.
fn replace(
    s: &Snapshot,
    st: &Shared,
    prefs: Prefs,
    keymap: Option<Vec<keys::KeyEntry>>,
    held: Held<'_>,
) -> Result<std::path::PathBuf, String> {
    busy(s)?;
    prefs.check()?;
    if let Some(k) = &keymap {
        Keymap::from_entries(k)?;
    }
    // A key commands file that cannot be read was set aside at launch; there is nothing of it to keep.
    let previous = Bundle::new(
        &studio::settings(st),
        settings_file::current_keymap().ok().flatten(),
    );
    let kept = settings_file::backup(&settings_file::backups(), &previous)?;
    settings_file::write_keymap(&keys::path(), keymap.as_deref())?;
    let (now, problem) = Keymap::load();
    *held.keys = now;
    crate::menubar::rebuild(held.keys);
    let applied = studio::replace_settings(st, prefs);
    held.browser.reload();
    applied?;
    problem.map_or(Ok(kept), Err)
}
