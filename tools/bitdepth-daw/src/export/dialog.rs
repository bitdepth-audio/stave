//! The Export window (⌘⇧R), in the Audio settings window's style: range,
//! sources, format, normalization and folder, then a progress bar with
//! Cancel and the result (files and the mixdown's loudness). While a
//! bounce or freeze renders, a small progress window shows instead.

use std::path::PathBuf;

use eframe::egui::{self, RichText};

use super::{Format, Normalize, Options, Range, RenderKind};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum RangeChoice {
    #[default]
    Song,
    Loop,
    Selection,
}

#[derive(Default)]
pub struct Dialog {
    pub open: bool,
    options: Options,
    /// The folder as typed (empty: the project's `Exports`).
    folder: String,
    range: RangeChoice,
}

/// "−14.2" or "−∞".
fn db(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.1}")
    } else {
        "−∞".into()
    }
}

/// The span of the clips `ids`, in beats.
fn span(s: &Snapshot, ids: &[u32]) -> Option<(f64, f64)> {
    let tempo = s.transport.tempo;
    let picked = s
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .filter(|c| ids.contains(&c.id));
    picked.fold(None, |acc, c| {
        let (a, b) = (c.start, c.end(tempo));
        Some(acc.map_or((a, b), |(x, y): (f64, f64)| (x.min(a), y.max(b))))
    })
}

impl Dialog {
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Draw the window (and any render's progress). `clips`: the
    /// arrangement's selected clips (the Selection range). Returns an
    /// error to show.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        s: &Snapshot,
        st: &Shared,
        clips: &[u32],
    ) -> Option<String> {
        let selection = span(s, clips);
        let job = studio::job(st);
        let running = job
            .as_ref()
            .filter(|j| s.activity.is_rendering() && j.result().is_none());
        let mut err = None;
        if let Some(j) = running.filter(|j| !(self.open && j.what == RenderKind::Export)) {
            egui::Window::new(j.what.as_str())
                .id(egui::Id::new("render-progress"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_TOP, [0.0, 40.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::ProgressBar::new(j.progress())
                                .desired_width(220.0)
                                .show_percentage(),
                        );
                        if ui.button("Cancel").clicked() {
                            j.cancel();
                        }
                    });
                });
        }
        if !self.open {
            return None;
        }
        let mut open = self.open;
        egui::Window::new("Export")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 40.0])
            .show(ctx, |ui| {
                let busy = running.is_some();
                ui.add_enabled_ui(!busy, |ui| {
                    egui::Grid::new("export")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| self.form(ui, s, selection));
                });
                ui.separator();
                match running {
                    Some(j) if j.what == RenderKind::Export => {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::ProgressBar::new(j.progress())
                                    .desired_width(260.0)
                                    .show_percentage(),
                            );
                            if ui.button("Cancel").clicked() {
                                j.cancel();
                            }
                        });
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(RichText::new("Export").color(TEAL)),
                                )
                                .clicked()
                            {
                                if let Err(e) = self.start(st, selection) {
                                    err = Some(e);
                                }
                            }
                            if busy {
                                ui.label(RichText::new("wait for the render to finish").color(DIM));
                            }
                        });
                        if let Some(Ok(o)) = job
                            .as_ref()
                            .filter(|j| j.what == RenderKind::Export)
                            .and_then(|j| j.result())
                        {
                            if let Some(l) = o.loudness {
                                ui.label(
                                    RichText::new(format!(
                                        "Mixdown: {} LUFS integrated · {} dBTP true peak",
                                        db(l.integrated),
                                        db(l.true_peak)
                                    ))
                                    .color(FG),
                                );
                            }
                            for f in &o.files {
                                ui.label(RichText::new(f.display().to_string()).small().color(DIM));
                            }
                            if let Some(f) = o.files.first() {
                                if ui.small_button("Show in Finder").clicked() {
                                    let _ = crate::finder::reveal(f);
                                }
                            }
                        }
                    }
                }
            });
        self.open = open;
        err
    }

    fn form(&mut self, ui: &mut egui::Ui, s: &Snapshot, selection: Option<(f64, f64)>) {
        ui.label(RichText::new("Range").color(DIM));
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.range, RangeChoice::Song, "Song")
                .on_hover_text(
                    "The start to the last clip's end, plus the tail until silence (at most 10 s)",
                );
            ui.radio_value(&mut self.range, RangeChoice::Loop, "Loop");
            ui.add_enabled_ui(selection.is_some(), |ui| {
                ui.radio_value(&mut self.range, RangeChoice::Selection, "Selection")
                    .on_hover_text("The selected clips' span")
            });
        });
        if self.range == RangeChoice::Selection && selection.is_none() {
            self.range = RangeChoice::Song;
        }
        ui.end_row();
        ui.label(RichText::new("Sources").color(DIM));
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.options.main, "Main");
            ui.checkbox(&mut self.options.stems, "Stems").on_hover_text(
                "One file per track, after its fader (dry: returns get their own stems)",
            );
        });
        ui.end_row();
        ui.label(RichText::new("Master").color(DIM));
        ui.checkbox(&mut self.options.master, "Apply to Main")
            .on_hover_text("Stems are always exported before the master chain");
        ui.end_row();
        ui.label(RichText::new("Format").color(DIM));
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.options.format, Format::Pcm24, "WAV 24-bit");
            ui.radio_value(
                &mut self.options.format,
                Format::Float32,
                "WAV 32-bit float",
            );
        });
        ui.end_row();
        ui.label(RichText::new("Normalize").color(DIM));
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.options.normalize, Normalize::Off, "None");
            ui.radio_value(&mut self.options.normalize, Normalize::TruePeak, "−1 dBTP")
                .on_hover_text("The mixdown's true peak to −1 dBTP; stems get the same gain");
        });
        ui.end_row();
        ui.label(RichText::new("Folder").color(DIM));
        let hint = format!("{}/Exports", s.folder);
        ui.add(
            egui::TextEdit::singleline(&mut self.folder)
                .hint_text(hint)
                .desired_width(320.0),
        );
        ui.end_row();
    }

    fn start(&mut self, st: &Shared, selection: Option<(f64, f64)>) -> Result<(), String> {
        self.options.range = match (self.range, selection) {
            (RangeChoice::Loop, _) => Range::Loop,
            (RangeChoice::Selection, Some((a, b))) => Range::Beats(a, b),
            _ => Range::Song,
        };
        self.options.folder = Some(self.folder.trim())
            .filter(|f| !f.is_empty())
            .map(PathBuf::from);
        if !self.options.main && !self.options.stems {
            return Err("nothing to export: turn on Main or Stems".into());
        }
        studio::export(st, self.options.clone()).map(|_| ())
    }
}
