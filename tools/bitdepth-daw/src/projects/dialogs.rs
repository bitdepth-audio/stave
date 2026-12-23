//! The project commands' side of the window: the New dialog (pick a
//! template), the native Open and Save As panels, Save as Template's
//! name field, "Save changes?" before unsaved work would be lost (New,
//! Open, quitting), "Revert to saved?", "Recover unsaved work?" after a
//! crash, and the window title; and showing the project and its backups
//! in Finder.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};

use super::{menu, template};
use crate::keys::{Command, Keymap};
use crate::studio::{self, Op, Shared, Snapshot};
use crate::theme::*;

/// What waits for the answer to "Save changes?".
#[derive(Clone)]
enum Then {
    New(String),
    Open(PathBuf),
    Quit,
}

enum ProjectDialog {
    SaveChanges(Then),
    NewTemplate(Vec<String>),
    SaveTemplate(String),
    Revert,
}

#[derive(Default)]
pub struct ProjectUi {
    dialog: Option<ProjectDialog>,
    /// The user agreed to quit: let the window close.
    quitting: bool,
    title: String,
}

impl ProjectUi {
    /// A project dialog is up (plugin windows stay under it).
    pub fn asking(&self) -> bool {
        self.dialog.is_some()
    }

    /// File › New Project…: pick a template.
    pub fn new_project(&mut self) {
        self.dialog = Some(ProjectDialog::NewTemplate(template::list(
            &super::templates(),
        )));
    }

    /// File › Open…: the project picked in the native panel.
    pub fn open_picked(&mut self, s: &Snapshot, st: &Shared) -> Result<(), String> {
        match crate::finder::FileDialog::new()
            .set_title("Open Project")
            .set_directory(super::root())
            .pick_folder()
        {
            Some(dir) => self.open(dir, s, st),
            None => Ok(()),
        }
    }

    /// Open the project in `dir` (asking about unsaved changes first).
    pub fn open(&mut self, dir: PathBuf, s: &Snapshot, st: &Shared) -> Result<(), String> {
        self.then(Then::Open(dir), s, st)
    }

    /// File › Save As…
    pub fn save_as(s: &Snapshot, st: &Shared) -> Result<(), String> {
        match crate::finder::FileDialog::new()
            .set_title("Save Project As")
            .set_directory(super::root())
            .set_file_name(super::name(Path::new(&s.folder)))
            .save_file()
        {
            Some(dest) => studio::request(st, Op::SaveAs(dest)),
            None => Ok(()),
        }
    }

    /// File › Collect and Save As…
    pub fn collect_as(s: &Snapshot, st: &Shared) -> Result<Option<String>, String> {
        let Some(dest) = crate::finder::FileDialog::new()
            .set_title("Collect and Save As")
            .set_directory(super::root())
            .set_file_name(super::name(Path::new(&s.folder)))
            .save_file()
        else {
            return Ok(None);
        };
        let report = studio::collect_as(st, dest)?;
        Ok(Some(format!(
            "Collected {} file(s); {} missing file(s)",
            report.copied.len(),
            report.missing.len()
        )))
    }

    /// File › Save as Template…: ask for its name.
    pub fn save_as_template(&mut self, s: &Snapshot) {
        self.dialog = Some(ProjectDialog::SaveTemplate(super::name(Path::new(
            &s.folder,
        ))));
    }

    /// File › Revert to Saved…: ask first.
    pub fn revert(&mut self, s: &Snapshot) -> Result<(), String> {
        if !s.dirty {
            Err("there are no unsaved changes to revert".into())
        } else if !Path::new(&s.folder).join(crate::session::SESSION).is_file() {
            Err("this project has not been saved yet".into())
        } else {
            self.dialog = Some(ProjectDialog::Revert);
            Ok(())
        }
    }

    /// File › Reveal Project in Finder.
    pub fn reveal(s: &Snapshot) -> Result<(), String> {
        let dir = Path::new(&s.folder);
        let file = dir.join(crate::session::SESSION);
        crate::finder::reveal(if file.is_file() { &file } else { dir })
    }

    /// File › Open Backup Folder.
    pub fn reveal_backups(s: &Snapshot) -> Result<(), String> {
        let dir = Path::new(&s.folder).join(super::backup::FOLDER);
        if dir.is_dir() {
            crate::finder::open_folder(&dir)
        } else {
            Err(format!(
                "“{}” has no backups yet (one is kept each time it is saved)",
                super::name(Path::new(&s.folder))
            ))
        }
    }

    /// Do `t` now, or ask about unsaved changes first.
    fn then(&mut self, t: Then, s: &Snapshot, st: &Shared) -> Result<(), String> {
        if s.dirty {
            self.dialog = Some(ProjectDialog::SaveChanges(t));
            Ok(())
        } else {
            self.finish(t, st)
        }
    }

    fn finish(&mut self, t: Then, st: &Shared) -> Result<(), String> {
        match t {
            Then::New(name) => studio::request(st, Op::New(name, None)),
            Then::Open(dir) => studio::request(st, Op::Open(dir)),
            Then::Quit => {
                self.quitting = true;
                Ok(())
            }
        }
    }

    /// Draw whatever dialog is open, follow the window's close button and
    /// keep the title current; returns an error to show.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        s: &Snapshot,
        st: &Shared,
        keys: &Keymap,
    ) -> Option<String> {
        let mut result = Ok(());
        let title = menu::title(&s.folder, s.dirty);
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if ctx.input(|i| i.viewport().close_requested()) && s.dirty && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(ProjectDialog::SaveChanges(Then::Quit));
        }
        if s.recovery {
            modal(ctx, "Recover unsaved work?", |ui| {
                ui.label(format!(
                    "Bloom quit unexpectedly with unsaved changes in “{}”.",
                    super::name(Path::new(&s.folder))
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Recover").clicked() {
                        result = studio::request(st, Op::Recover(true));
                    }
                    if ui.button("Discard").clicked() {
                        result = studio::request(st, Op::Recover(false));
                    }
                });
            });
        }
        match self.dialog.take() {
            Some(ProjectDialog::NewTemplate(list)) => {
                let mut keep = true;
                modal(ctx, "New Project", |ui| {
                    ui.label(RichText::new("Start from a template").color(DIM));
                    ui.add_space(4.0);
                    for t in &list {
                        if ui
                            .add_sized([240.0, 24.0], egui::Button::new(t.as_str()).fill(RAISE))
                            .clicked()
                        {
                            keep = false;
                            result = self.then(Then::New(t.clone()), s, st);
                        }
                    }
                    ui.add_space(6.0);
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
                if keep && self.dialog.is_none() {
                    self.dialog = Some(ProjectDialog::NewTemplate(list));
                }
            }
            Some(ProjectDialog::SaveTemplate(mut name)) => {
                let mut keep = true;
                modal(ctx, "Save as Template", |ui| {
                    let from = keys.tip("New projects can start from it", Command::NewProject);
                    ui.label(RichText::new(from + ".").color(DIM));
                    let field = ui.text_edit_singleline(&mut name);
                    field.request_focus();
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() || enter {
                            keep = false;
                            result = studio::request(st, Op::SaveTemplate(name.clone()));
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
                if keep {
                    self.dialog = Some(ProjectDialog::SaveTemplate(name));
                }
            }
            Some(ProjectDialog::Revert) => {
                let mut keep = true;
                modal(ctx, "Revert to Saved", |ui| {
                    ui.label(format!(
                        "Go back to “{}” as it was last saved?",
                        super::name(Path::new(&s.folder))
                    ));
                    ui.label(RichText::new("The changes made since are lost.").color(DIM));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Revert").clicked() {
                            keep = false;
                            result = studio::request(st, Op::Open(PathBuf::from(&s.folder)));
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
                if keep {
                    self.dialog = Some(ProjectDialog::Revert);
                }
            }
            Some(ProjectDialog::SaveChanges(t)) => {
                let mut keep = true;
                modal(ctx, "Unsaved changes", |ui| {
                    ui.label(format!(
                        "Save the changes to “{}”?",
                        super::name(Path::new(&s.folder))
                    ));
                    ui.label(RichText::new("If you don't, they are lost.").color(DIM));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            keep = false;
                            result = studio::request(st, Op::Save)
                                .and_then(|()| self.finish(t.clone(), st));
                        }
                        if ui.button("Don't Save").clicked() {
                            keep = false;
                            result = self.finish(t.clone(), st);
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
                if keep {
                    self.dialog = Some(ProjectDialog::SaveChanges(t));
                }
            }
            None => {}
        }
        if self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        result.err()
    }
}

/// A small dialog in the middle of the window.
fn modal(ctx: &egui::Context, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, -40.0])
        .show(ctx, body);
}
