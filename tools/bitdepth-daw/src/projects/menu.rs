//! The top bar's ☰ menu: the project commands, Open Recent, the browser, Chat, Capture Hardware,
//! Develop plugins, Audio settings, Check for Updates and About. A recent project picked here reaches the project
//! dialogs through egui's temporary data (`OPEN_RECENT`), since a menu
//! item can only fire plain commands.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};

use crate::keys::{Command, Keymap};
use crate::studio::Snapshot;
use crate::theme::*;

/// Where a picked recent project waits for the project dialogs.
pub const OPEN_RECENT: &str = "projects.open-recent";

const ITEMS: &[Command] = &[
    Command::NewProject,
    Command::OpenProject,
    Command::SaveProject,
    Command::SaveProjectAs,
    Command::SaveAsTemplate,
    Command::Export,
];
const VIEW: &[Command] = &[
    Command::ToggleBrowser,
    Command::Chat,
    Command::Settings,
    Command::CaptureHardware,
    Command::Develop,
];
const APP: &[Command] = &[Command::CheckForUpdates, Command::About, Command::Quit];

/// Draw the menu under `anchor` while it is open; returns what was picked.
pub fn show(
    ui: &egui::Ui,
    id: egui::Id,
    anchor: &egui::Response,
    s: &Snapshot,
    keys: &Keymap,
) -> Vec<Command> {
    let mut fired = Vec::new();
    egui::popup::popup_below_widget(ui, id, anchor, |ui| {
        ui.set_min_width(250.0);
        let mut item = |ui: &mut egui::Ui, c: Command| {
            let text = format!("{:<26}{}", c.title(), keys.label(c));
            if ui.add(egui::Button::new(text).frame(false)).clicked() {
                fired.push(c);
                ui.memory_mut(|m| m.close_popup());
            }
        };
        for &c in ITEMS {
            item(ui, c);
        }
        // Projects moved or deleted since are left out.
        let others: Vec<&PathBuf> = s
            .recent
            .iter()
            .filter(|d| {
                d.display().to_string() != s.folder && d.join(crate::session::SESSION).is_file()
            })
            .collect();
        if !others.is_empty() {
            ui.separator();
            ui.label(RichText::new("Open Recent").small().color(DIM));
            for dir in others {
                if ui
                    .add(egui::Button::new(super::name(dir)).frame(false))
                    .on_hover_text(dir.display().to_string())
                    .clicked()
                {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(egui::Id::new(OPEN_RECENT), dir.clone()));
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        }
        ui.separator();
        for &c in VIEW {
            item(ui, c);
        }
        ui.separator();
        for &c in APP {
            item(ui, c);
        }
    });
    fired
}

/// The recent project picked in the menu, if one was.
pub fn picked(ctx: &egui::Context) -> Option<PathBuf> {
    ctx.data_mut(|d| d.remove_temp::<PathBuf>(egui::Id::new(OPEN_RECENT)))
}

/// The window title: the project's name, starred while it has unsaved changes.
pub fn title(folder: &str, dirty: bool) -> String {
    format!(
        "{}{} — Bloom",
        super::name(Path::new(folder)),
        if dirty { "*" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_title_names_the_project_and_marks_unsaved_changes() {
        assert_eq!(
            super::title("/Volumes/Music/Bitdepth/Song", false),
            "Song — Bloom"
        );
        assert_eq!(
            super::title("/Volumes/Music/Bitdepth/Song", true),
            "Song* — Bloom"
        );
    }
}
