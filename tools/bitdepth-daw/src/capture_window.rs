//! The Capture window: model your hardware. Choose what you are
//! capturing (an impulse response, or a device to model), the output that
//! feeds the gear and the input its return comes back on, a safe send
//! level and a name; Capture plays the test signal and records the
//! return; the result lands in `~/Music/Bitdepth/Captures/`, ready for
//! Replica (and its trainer, for device captures).

use eframe::egui::{self, RichText};

use crate::studio::{self, CaptureKind, Shared, Snapshot};
use crate::theme::*;

pub struct CaptureWindow {
    pub open: bool,
    kind: CaptureKind,
    out: Option<String>,
    input: Option<String>,
    level_db: f64,
    name: String,
    /// Training a model from the last device capture.
    training: studio::Training,
    minutes: u32,
    /// Replica just put on a track with the trained model (Play it): the
    /// window opens it in the device dock.
    pub open_device: Option<u32>,
}

impl Default for CaptureWindow {
    fn default() -> Self {
        CaptureWindow {
            open: false,
            kind: CaptureKind::Device,
            out: None,
            input: None,
            level_db: -18.0,
            name: String::new(),
            training: studio::Training::default(),
            minutes: 30,
            open_device: None,
        }
    }
}

impl CaptureWindow {
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Draw it; returns an error to show.
    pub fn show(&mut self, ctx: &egui::Context, s: &Snapshot, st: &Shared) -> Option<String> {
        let mut open = self.open;
        let mut err = None;
        let state = studio::capture_state(st);
        egui::Window::new("Capture Hardware").open(&mut open).collapsible(false).resizable(false).default_width(360.0).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.horizontal(|ui| {
                for (k, label, tip) in [
                    (CaptureKind::Device, "Device", "An amp, preamp or pedal: a capture to train a model from"),
                    (CaptureKind::Ir, "Impulse response", "A cab through a mic, a reverb, a room"),
                ] {
                    if ui.selectable_label(self.kind == k, label).on_hover_text(tip).clicked() {
                        self.kind = k;
                    }
                }
            });
            let outs: Vec<String> = s.io.outputs.iter().map(|p| p.name.clone()).filter(|n| !s.io.main.is_empty() || !n.is_empty()).collect();
            let ins: Vec<String> = s.io.inputs.iter().map(|p| p.name.clone()).collect();
            egui::Grid::new("capture-grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label(RichText::new("Send to gear").color(DIM));
                pick(ui, "capture-out", &mut self.out, &outs);
                ui.end_row();
                ui.label(RichText::new("Return from gear").color(DIM));
                pick(ui, "capture-in", &mut self.input, &ins);
                ui.end_row();
                ui.label(RichText::new("Send level").color(DIM));
                ui.add(egui::Slider::new(&mut self.level_db, -40.0..=-6.0).suffix(" dBFS").step_by(1.0));
                ui.end_row();
                ui.label(RichText::new("Name").color(DIM));
                ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("e.g. Manley VoxBox, Axe-Fx Plexi").desired_width(220.0));
                ui.end_row();
            });
            ui.label(RichText::new(match self.kind {
                CaptureKind::Device => "About 4 minutes. Set the gear as you want it modelled; start quiet and raise the level until the return is healthy without clipping. Reamping a guitar amp: go through a reamp box.",
                CaptureKind::Ir => "About 45 seconds of sweeps. Keep the room quiet; for a cab, mic it as you would to record.",
            }).small().color(DIM));
            ui.separator();
            if state.running || state.analysing {
                let label = if state.analysing { "Analysing…".to_string() } else { format!("Capturing… return peak {:.1} dBFS", state.peak_dbfs) };
                ui.add(egui::ProgressBar::new(if state.analysing { 1.0 } else { state.progress }).text(label));
                if state.peak_dbfs > -0.5 {
                    ui.label(RichText::new("The return is clipping — cancel and turn the gear's output down.").color(RED));
                }
                if ui.button("Cancel").clicked() {
                    studio::cancel_capture(st);
                }
            } else {
                let ready = self.out.is_some() && self.input.is_some();
                if ui.add_enabled(ready, egui::Button::new(RichText::new("  Capture  ").strong())).clicked() {
                    if let (Some(o), Some(i)) = (&self.out, &self.input) {
                        err = studio::start_capture(st, self.kind, o, i, self.level_db, &self.name).err();
                    }
                }
                if let (Some(dir), Some(summary)) = (&state.saved, &state.summary) {
                    ui.label(RichText::new(summary).color(FG));
                    if ui.link(RichText::new(dir).small()).on_hover_text("Show in Finder").clicked() {
                        let _ = std::process::Command::new("open").arg("-R").arg(dir).spawn();
                    }
                }
                if let Some(e) = &state.error {
                    ui.label(RichText::new(e).color(RED));
                }
                if let (Some(dir), true) = (&state.saved, self.kind == CaptureKind::Device) {
                    self.train(ui, dir, s, st, &mut err);
                }
            }
        });
        self.open = open;
        err
    }
}

impl CaptureWindow {
    /// Train a Replica model from the capture just saved.
    fn train(
        &mut self,
        ui: &mut egui::Ui,
        dir: &str,
        s: &Snapshot,
        st: &Shared,
        err: &mut Option<String>,
    ) {
        ui.separator();
        let t = self.training.lock().unwrap().clone();
        if let studio::TrainState::Running { line } = &t {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(format!("Training… {line}")).small());
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
            return;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Budget").color(DIM));
            ui.add(egui::Slider::new(&mut self.minutes, 5..=120).suffix(" min"));
            if ui
                .button("Train model")
                .on_hover_text(
                    "Train a Replica model of this device (on this Mac, in the background)",
                )
                .clicked()
            {
                *err = studio::start_training(
                    &self.training,
                    std::path::Path::new(dir),
                    "lite",
                    self.minutes,
                )
                .err();
            }
        });
        match &t {
            studio::TrainState::Done { model, line } => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Model ready: {line}"))
                            .color(FG)
                            .small(),
                    );
                    // Replica with the new model, on the selected track (or a new one), shown in the dock.
                    if ui
                        .button("Play it")
                        .on_hover_text("Add Replica with this model to the selected track")
                        .clicked()
                    {
                        let target = s
                            .selected
                            .filter(|id| s.tracks.iter().any(|t| t.id == *id))
                            .map_or(studio::AmpTarget::NewTrack, studio::AmpTarget::Track);
                        match studio::play_amp(
                            st,
                            target,
                            Some(std::path::Path::new(model)),
                            None,
                            false,
                        ) {
                            Ok(p) => self.open_device = Some(p.uid),
                            Err(e) => *err = Some(e),
                        }
                    }
                });
                ui.label(RichText::new(model).small().color(DIM));
            }
            studio::TrainState::Failed { error } => {
                ui.label(RichText::new(error).color(RED).small());
            }
            studio::TrainState::Idle | studio::TrainState::Running { .. } => {}
        }
    }
}

fn pick(ui: &mut egui::Ui, id: &str, current: &mut Option<String>, choices: &[String]) {
    egui::ComboBox::from_id_source(id)
        .selected_text(current.clone().unwrap_or_else(|| "Choose…".into()))
        .width(220.0)
        .show_ui(ui, |ui| {
            for c in choices {
                if ui
                    .selectable_label(current.as_deref() == Some(c), c)
                    .clicked()
                {
                    *current = Some(c.clone());
                }
            }
        });
}
