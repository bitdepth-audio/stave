//! In-app updates (`crates/bitdepth-update`) as the studio shows them:
//! a daily background check (opt-out in Settings), ☰ → Check for
//! Updates, an offer (Install, Later, Skip This Version), and a staged
//! update that is swapped in when Bitdepth quits ("Restart now" quits
//! and reopens it).
//!
//! The appcast URL comes from `BITDEPTH_APPCAST_URL` or else the app's
//! Info.plist (`BitdepthAppcastURL`, set by scripts/ship/build-release.sh);
//! with neither (a development build) there are no updates. The new app
//! must pass `codesign` and Gatekeeper, so updates install only once
//! releases carry a Developer ID (docs/shipping.md).

#[cfg(not(target_arch = "wasm32"))]
use bitdepth_update::{bundle, trust, Config, Status, Updater};
use eframe::egui::{self, RichText};

use crate::theme::*;

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub struct Updates;

#[cfg(target_arch = "wasm32")]
impl Updates {
    pub fn new() -> Self {
        Self
    }
    pub fn check_now(&mut self) {}
    pub fn tick(&mut self) {}
    pub fn show(&mut self, _ctx: &egui::Context) -> Option<String> {
        None
    }
    pub fn settings(&self, _ui: &mut egui::Ui) -> Option<String> {
        None
    }
    pub fn finish(&mut self) {}
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct Updates {
    updater: Option<Updater>,
    /// The user asked (a check or an install), so progress, "up to date"
    /// and failures are shown; an automatic check stays quiet unless it
    /// finds something.
    asked: bool,
    /// A staged update's window was put away ("Later").
    later: bool,
    /// Reopen Bloom after the swap on quit.
    relaunch: bool,
}

/// The appcast to read, if this build has one.
#[cfg(not(target_arch = "wasm32"))]
fn appcast(installed: Option<&std::path::Path>) -> Option<String> {
    std::env::var("BITDEPTH_APPCAST_URL")
        .ok()
        .or_else(|| bundle::info(installed?, "BitdepthAppcastURL").ok())
        .filter(|u| !u.is_empty())
}

#[cfg(not(target_arch = "wasm32"))]
impl Updates {
    pub fn new() -> Updates {
        let installed = std::env::current_exe()
            .ok()
            .and_then(|e| bundle::containing(&e));
        let Some(url) = appcast(installed.as_deref()) else {
            return Updates::default();
        };
        let home = crate::projects::home();
        let config = Config {
            appcast: url,
            current: crate::about::VERSION
                .parse()
                .expect("the crate version is a version"),
            installed,
            state: crate::projects::support().join("update.json"),
            cache: home.join("Library/Caches/Bitdepth/Updates"),
            trust: trust::gatekeeper,
        };
        Updates {
            updater: Some(Updater::new(config)),
            ..Updates::default()
        }
    }

    /// Each frame: start the daily check when it is due.
    pub fn tick(&self) {
        if let Some(u) = &self.updater {
            u.check_if_due();
        }
    }

    /// ☰ → Check for Updates.
    pub fn check_now(&mut self) {
        self.asked = true;
        self.later = false;
        if let Some(u) = &self.updater {
            u.check_now();
        }
    }

    /// The update windows; returns an error to flash.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<String> {
        let Some(u) = self.updater.clone() else {
            if self.asked
                && window(ctx, "Updates", |ui| {
                    ui.label("This build of Bloom has no update feed (development builds do not update).")
                })
            {
                self.asked = false;
            }
            return None;
        };
        let current = crate::about::VERSION;
        match u.status() {
            Status::Idle => {}
            Status::Checking => {
                if self.asked
                    && window(ctx, "Updates", |ui| {
                        ui.horizontal(|ui| (ui.spinner(), ui.label("Checking for updates…")))
                            .response
                    })
                {
                    self.asked = false;
                }
            }
            Status::UpToDate => {
                if !self.asked
                    || window(ctx, "Updates", |ui| {
                        ui.label(format!("Bloom {current} is the newest version."))
                    })
                {
                    self.asked = false;
                    u.dismiss();
                }
            }
            Status::Failed(e) => {
                if !self.asked
                    || window(ctx, "Updates", |ui| ui.label(RichText::new(&e).color(RED)))
                {
                    self.asked = false;
                    u.dismiss();
                }
            }
            Status::Available(r) => {
                let mut pick = None;
                egui::Window::new("Update available")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.set_max_width(380.0);
                        ui.label(format!(
                            "Bloom {} is available. You have {current}.",
                            r.version
                        ));
                        if !r.notes.is_empty() {
                            ui.label(RichText::new(&r.notes).small().color(DIM));
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            for (label, choice) in
                                [("Install", 0), ("Later", 1), ("Skip this version", 2)]
                            {
                                if ui.button(label).clicked() {
                                    pick = Some(choice);
                                }
                            }
                        });
                    });
                match pick {
                    Some(0) => {
                        self.asked = true;
                        u.install();
                    }
                    Some(1) => {
                        self.asked = false;
                        u.dismiss();
                    }
                    Some(_) => return u.skip().err(),
                    None => {}
                }
            }
            Status::Downloading(r) => {
                if self.asked
                    && window(ctx, "Updates", |ui| {
                        ui.horizontal(|ui| {
                            (
                                ui.spinner(),
                                ui.label(format!("Downloading and checking Bloom {}…", r.version)),
                            )
                        })
                        .response
                    })
                {
                    self.asked = false;
                }
            }
            Status::Ready(r) => {
                if !self.later {
                    let mut pick = None;
                    egui::Window::new("Update ready")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                        .show(ctx, |ui| {
                            ui.label(format!(
                                "Bloom {} is ready. It installs when you quit.",
                                r.version
                            ));
                            ui.horizontal(|ui| {
                                if ui.button("Restart now").clicked() {
                                    pick = Some(true);
                                }
                                if ui.button("Later").clicked() {
                                    pick = Some(false);
                                }
                            });
                        });
                    match pick {
                        Some(true) => {
                            self.relaunch = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        Some(false) => self.later = true,
                        None => {}
                    }
                }
            }
        }
        None
    }

    /// The Settings row: the daily check's switch.
    pub fn settings(&self, ui: &mut egui::Ui) -> Option<String> {
        let u = self.updater.as_ref()?;
        let mut on = u.automatic();
        if ui
            .checkbox(&mut on, "Check for updates daily")
            .on_hover_text("Bloom asks before installing anything")
            .changed()
        {
            return u.set_automatic(on).err();
        }
        None
    }

    /// On quit: swap a staged update in (and reopen it after "Restart now").
    pub fn finish(&self) {
        if let Some(u) = &self.updater {
            if let Err(e) = u.finish(self.relaunch) {
                eprintln!("the update was not installed: {e}");
            }
        }
    }
}

/// A small centred message window with OK; returns whether OK was clicked.
fn window(
    ctx: &egui::Context,
    title: &str,
    body: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> bool {
    let mut ok = false;
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(380.0);
            body(ui);
            ui.add_space(6.0);
            ok = ui.button("OK").clicked();
        });
    ok
}
