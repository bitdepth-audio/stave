//! The settings window's MIDI section: each connected controller, on or
//! off, and MPE for one that sends no MPE configuration of its own; with
//! the zone it is read with and what could not be read from it.

use eframe::egui::{self, RichText};

use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

/// The MIDI section; an error to show if a setting could not be saved.
pub fn midi(ui: &mut egui::Ui, s: &Snapshot, st: &Shared) -> Option<Result<(), String>> {
    let mut result = None;
    ui.label(RichText::new("MIDI controllers").strong());
    if s.midi_sources.is_empty() {
        ui.label(RichText::new("No MIDI controllers connected").color(DIM));
        return None;
    }
    egui::Grid::new("midi-sources")
        .num_columns(4)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            for m in &s.midi_sources {
                let mut d = s.midi_prefs.device(&m.name);
                let before = d;
                ui.checkbox(&mut d.enabled, &m.name)
                    .on_hover_text("Off: its notes and controllers are ignored");
                ui.checkbox(&mut d.mpe, "MPE").on_hover_text(
                    "Read it as an MPE controller (15 member channels) even though it sends no MPE setup",
                );
                let zone = match (m.status.lower_zone, m.status.upper_zone) {
                    (0, 0) => "plain MIDI".to_string(),
                    (l, 0) => format!("MPE, {l} channels"),
                    (0, u) => format!("MPE upper zone, {u} channels"),
                    (l, u) => format!("MPE, {l} + {u} channels"),
                };
                ui.label(RichText::new(zone).color(DIM));
                if m.status.unsupported > 0 {
                    ui.label(
                        RichText::new(format!("{} messages not understood", m.status.unsupported))
                            .color(AMBER),
                    );
                } else {
                    ui.label("");
                }
                ui.end_row();
                if d != before {
                    result = Some(studio::set_midi_device(st, &m.name, d));
                }
            }
        });
    result
}
