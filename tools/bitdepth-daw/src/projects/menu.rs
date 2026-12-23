//! The top bar's ☰ menu: the project commands, Open Recent, the browser,
//! Chat, Settings, Capture Hardware, Develop plugins, Check for Updates,
//! About and Quit. What is picked runs as a menu bar pick does.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};

use crate::keys::{Command, Keymap};
use crate::menubar::Action;
use crate::studio::Snapshot;
use crate::theme::*;

/// The menu's commands, a rule between groups; Open Recent follows the first.
const GROUPS: [&[Command]; 3] = [
    &[
        Command::NewProject,
        Command::OpenProject,
        Command::SaveProject,
        Command::SaveProjectAs,
        Command::SaveAsTemplate,
        Command::ImportAls,
        Command::Export,
    ],
    &[
        Command::ToggleBrowser,
        Command::Chat,
        Command::Settings,
        Command::CaptureHardware,
        Command::Develop,
    ],
    &[Command::CheckForUpdates, Command::About, Command::Quit],
];

/// Draw the menu under `anchor` while it is open; returns what was picked.
pub fn show(
    ui: &egui::Ui,
    id: egui::Id,
    anchor: &egui::Response,
    s: &Snapshot,
    keys: &Keymap,
) -> Option<Action> {
    let mut picked = None;
    egui::popup::popup_below_widget(ui, id, anchor, |ui| {
        ui.set_min_width(250.0);
        for (i, group) in GROUPS.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            for &c in *group {
                let text = format!("{:<26}{}", c.title(), keys.label(c));
                if ui.add(egui::Button::new(text).frame(false)).clicked() {
                    picked = Some(Action::Run(c));
                }
            }
            if i == 0 {
                picked = recent(ui, s).or(picked.take());
            }
        }
        if picked.is_some() {
            ui.memory_mut(|m| m.close_popup());
        }
    });
    picked
}

/// Open Recent, under a rule: the other projects still there (moved or
/// deleted ones are left out); returns the one picked.
fn recent(ui: &mut egui::Ui, s: &Snapshot) -> Option<Action> {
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
    }
    let mut picked = None;
    for dir in others {
        if ui
            .add(egui::Button::new(super::name(dir)).frame(false))
            .on_hover_text(dir.display().to_string())
            .clicked()
        {
            picked = Some(Action::OpenRecent(dir.clone()));
        }
    }
    picked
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
