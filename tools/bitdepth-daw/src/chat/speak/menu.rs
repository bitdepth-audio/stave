//! The chat header's Speak menu: when replies are spoken, and the voices.

use eframe::egui::{self, RichText};

use super::prefs::{Mode, Prefs};
use crate::theme::*;

/// The menu; true if a setting changed.
pub fn menu(ui: &mut egui::Ui, prefs: &mut Prefs) -> bool {
    let mut changed = false;
    let title = RichText::new(format!("Speak: {}", prefs.mode.label())).small();
    ui.menu_button(title, |ui| {
        ui.label(RichText::new("Speak replies").small().color(DIM));
        for m in Mode::ALL {
            changed |= ui.radio_value(&mut prefs.mode, m, m.label()).changed();
        }
        ui.separator();
        ui.label(
            RichText::new("macOS voice (empty: the system's)")
                .small()
                .color(DIM),
        );
        changed |= ui
            .add(egui::TextEdit::singleline(&mut prefs.system_voice).desired_width(200.0))
            .changed();
        ui.label(
            RichText::new("ElevenLabs voice id (key in ~/.config/elevenlabs/key)")
                .small()
                .color(DIM),
        );
        changed |= ui
            .add(egui::TextEdit::singleline(&mut prefs.elevenlabs_voice).desired_width(200.0))
            .changed();
    })
    .response
    .on_hover_text("Say replies aloud: only those asked by voice, all, or none");
    changed
}
