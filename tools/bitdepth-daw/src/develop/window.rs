//! The Develop window (☰ → Develop plugins…): the plugins source folder
//! and where builds run, then every insert in the session with its
//! reported latency and, for a Bitdepth plugin the source folder builds,
//! Rebuild & reload, Reload, Validate and Bench; then the jobs, and the
//! selected job's log as it streams.

use std::sync::Arc;
use std::time::Duration;

use crate::Instant;

use eframe::egui::{self, Color32, RichText};

use super::job::{Job, Kind, Status};
use super::settings::Builds;
use crate::studio::{self, DevInsert, Shared, Snapshot};
use crate::theme::*;

/// How often the window rereads the source folder and the tools.
const REFRESH: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct DevelopWindow {
    pub open: bool,
    /// The last reading: inserts with their crates, and the overview.
    inserts: Vec<DevInsert>,
    overview: serde_json::Value,
    read_at: Option<Instant>,
    /// The job whose log shows.
    selected: Option<u32>,
    /// The plugins folder being typed.
    folder: Option<String>,
}

impl DevelopWindow {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.read_at = None;
    }

    fn refresh(&mut self, st: &Shared) {
        if self.read_at.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        self.overview = super::api::overview(st);
        self.inserts = studio::develop_inserts(st);
        self.read_at = Some(Instant::now());
    }

    /// Draw it; returns an error to show.
    pub fn show(&mut self, ctx: &egui::Context, s: &Snapshot, st: &Shared) -> Option<String> {
        self.refresh(st);
        let mut open = self.open;
        let mut err = None;
        let jobs = studio::develop_jobs(st);
        egui::Window::new("Develop plugins")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(640.0)
            .default_height(560.0)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                if let Some(e) = self.settings(ui, st) {
                    err = Some(e);
                }
                ui.separator();
                if let Some(e) = self.insert_rows(ui, s, st, &jobs) {
                    err = Some(e);
                }
                ui.separator();
                self.performance(ui, st);
                ui.separator();
                self.job_list(ui, &jobs);
                self.log(ui, &jobs);
            });
        self.open = open;
        // A running job streams: keep repainting while one runs.
        if self.open && jobs.iter().any(|j| j.running()) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        err
    }

    fn settings(&mut self, ui: &mut egui::Ui, st: &Shared) -> Option<String> {
        let mut err = None;
        let o = &self.overview;
        let settings = studio::develop_settings(st);
        egui::Grid::new("develop-settings")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Plugins source").color(DIM));
                ui.horizontal(|ui| {
                    let shown = o["checkout"]["path"].as_str().unwrap_or("").to_string();
                    let text = self.folder.get_or_insert(shown);
                    let edit = ui
                        .add(egui::TextEdit::singleline(text).desired_width(330.0))
                        .on_hover_text("The plugins checkout: its plugins/ folder and scripts/");
                    if edit.lost_focus() {
                        let p = text.trim().to_string();
                        err = studio::set_develop_settings(st, |s| {
                            s.plugins = (!p.is_empty()).then(|| p.into())
                        })
                        .err();
                        self.read_at = None;
                        self.folder = None;
                    }
                    if ui.button("Choose…").clicked() {
                        if let Some(dir) = crate::finder::FileDialog::new()
                            .set_title("The plugins source folder")
                            .pick_folder()
                        {
                            err = studio::set_develop_settings(st, |s| s.plugins = Some(dir)).err();
                            self.read_at = None;
                            self.folder = None;
                        }
                    }
                });
                ui.end_row();
                ui.label("");
                let state = if !o["checkout"]["exists"].as_bool().unwrap_or(false) {
                    RichText::new("not found: no plugins/ and scripts/ there").color(RED)
                } else if let Some(why) = o["checkout"]["linked"].as_str() {
                    RichText::new(format!(
                        "builds against a local framework: builds run on this Mac ({why})"
                    ))
                    .color(DIM)
                } else {
                    RichText::new("found").color(TEAL)
                };
                ui.label(state.small());
                ui.end_row();
                ui.label(RichText::new("Builds run on").color(DIM));
                ui.horizontal(|ui| {
                    for b in Builds::ALL {
                        let tip = match b {
                            Builds::Auto => "The build host when it can build there, else this Mac",
                            Builds::Host => "The macOS build host (scripts/offload.sh macos)",
                            Builds::Local => "This Mac, at low priority",
                        };
                        if ui
                            .selectable_label(settings.builds == b, b.label())
                            .on_hover_text(tip)
                            .clicked()
                        {
                            err = studio::set_develop_settings(st, |s| s.builds = b).err();
                        }
                    }
                    if !o["build_host"].as_bool().unwrap_or(false) {
                        ui.label(RichText::new("no build host configured").small().color(DIM));
                    }
                });
                ui.end_row();
                ui.label(RichText::new("Plugin checker").color(DIM));
                ui.horizontal(|ui| {
                    match o["stave"].as_str() {
                        Some(p) => {
                            ui.label(RichText::new("ready").color(TEAL))
                                .on_hover_text(p);
                        }
                        None => {
                            ui.label(RichText::new("not built").color(AMBER));
                        }
                    }
                    if ui
                        .button("Build tools")
                        .on_hover_text(
                            "Build the checker that Validate and Bench run (release, low priority)",
                        )
                        .clicked()
                    {
                        err = studio::develop_build_tools(st)
                            .map(|j| self.selected = Some(j.id))
                            .err();
                        self.read_at = None;
                    }
                });
                ui.end_row();
            });
        err
    }

    fn insert_rows(
        &mut self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        st: &Shared,
        jobs: &[Arc<Job>],
    ) -> Option<String> {
        let mut err = None;
        if self.inserts.is_empty() {
            ui.label(RichText::new("No plugins in this session. Add a Bitdepth plugin to a track to develop it here.").color(DIM));
            return None;
        }
        let rate = s.device.sample_rate.max(1.0);
        egui::ScrollArea::vertical().id_source("develop-inserts").max_height(180.0).show(ui, |ui| {
            egui::Grid::new("develop-inserts-grid").num_columns(4).spacing([10.0, 4.0]).striped(true).show(ui, |ui| {
                for h in ["Track", "Plugin", "Latency", ""] {
                    ui.label(RichText::new(h).small().color(DIM));
                }
                ui.end_row();
                for r in &self.inserts {
                    ui.label(&r.track_name);
                    let name = RichText::new(&r.name).color(if r.krate.is_some() { FG } else { DIM });
                    let tip = match (&r.krate, &r.build) {
                        (_, Some(b)) => format!("playing the build {}", b.display()),
                        (Some(_), None) => "playing the installed plugin".to_string(),
                        (None, None) => "not built from the plugins source folder".to_string(),
                    };
                    ui.label(if r.build.is_some() { name.color(AMBER) } else { name }).on_hover_text(tip);
                    let latency = s.latency.get(&r.uid).copied().or(r.latency);
                    match latency {
                        Some(f) => ui.label(RichText::new(format!("{f} smp · {:.1} ms", f64::from(f) / rate * 1000.0)).monospace()),
                        None => ui.label(RichText::new("not loaded").color(DIM)),
                    };
                    ui.horizontal(|ui| {
                        let busy = |k: Kind| jobs.iter().any(|j| j.kind == k && j.uid == Some(r.uid) && j.running());
                        if r.krate.is_some() {
                            let label = if busy(Kind::Build) { "Building…" } else { "Rebuild & reload" };
                            if ui.add_enabled(!busy(Kind::Build), egui::Button::new(label)).on_hover_text("Build it from source, install it, and reload it in place with its settings (every insert of it)").clicked() {
                                err = studio::develop_build(st, r.uid).map(|j| self.selected = Some(j.id)).err();
                            }
                            if ui.button("Reload").on_hover_text("Reload it from the installed plugin (built some other way)").clicked() {
                                err = studio::develop_reload(st, r.uid).err();
                            }
                        }
                        for (k, label, tip) in [(Kind::Validate, "Validate", "Run the validation suite on it (fresh instances, outside Bloom)"), (Kind::Bench, "Bench", "Measure its CPU against real time and its latency (outside Bloom)")] {
                            if ui.add_enabled(!busy(k), egui::Button::new(label)).on_hover_text(tip).clicked() {
                                err = studio::develop_check(st, r.uid, k).map(|j| self.selected = Some(j.id)).err();
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        });
        err
    }

    /// Bloom's frames and each open editor's main-thread cost (as
    /// `/api/perf` has them), since the last reset.
    fn performance(&mut self, ui: &mut egui::Ui, st: &Shared) {
        let r = studio::perf::report(st);
        let ui_perf = &r["ui"];
        ui.horizontal(|ui| {
            ui.label(RichText::new("Performance").color(DIM));
            ui.label(
                RichText::new(format!(
                    "UI {:.0} fps · frame {:.1} ms mean, {:.1} ms p99",
                    ui_perf["fps"].as_f64().unwrap_or(0.0),
                    ui_perf["frame_mean_ms"].as_f64().unwrap_or(0.0),
                    ui_perf["frame_p99_ms"].as_f64().unwrap_or(0.0),
                ))
                .monospace(),
            );
            if ui
                .small_button("Reset")
                .on_hover_text("Start the figures afresh (also the engine's in /api/perf)")
                .clicked()
            {
                studio::perf::reset(st);
            }
        });
        let editors = r["editors"].as_array().cloned().unwrap_or_default();
        if editors.is_empty() {
            ui.label(
                RichText::new("No plugin editors open (they open in the Devices dock).")
                    .small()
                    .color(DIM),
            );
            return;
        }
        egui::Grid::new("develop-perf-grid")
            .num_columns(5)
            .spacing([10.0, 3.0])
            .striped(true)
            .show(ui, |ui| {
                for h in [
                    "Editor",
                    "State",
                    "Main thread",
                    "Paints/s",
                    "Paint mean / max",
                ] {
                    ui.label(RichText::new(h).small().color(DIM));
                }
                ui.end_row();
                for e in &editors {
                    let pct = e["main_thread_pct"].as_f64().unwrap_or(0.0);
                    ui.label(format!(
                        "{} · {}",
                        e["track_name"].as_str().unwrap_or(""),
                        e["name"].as_str().unwrap_or("")
                    ));
                    let (state, ink) = if e["visible"].as_bool().unwrap_or(false) {
                        ("shown", TEAL)
                    } else if e["attached"].as_bool().unwrap_or(false) {
                        ("hidden", AMBER)
                    } else {
                        ("out of the window", DIM)
                    };
                    ui.label(RichText::new(state).color(ink));
                    let ink = if pct >= 25.0 {
                        RED
                    } else if pct >= 10.0 {
                        AMBER
                    } else {
                        FG
                    };
                    ui.label(RichText::new(format!("{pct:.1} %")).monospace().color(ink));
                    ui.label(
                        RichText::new(format!("{:.0}", e["paints_per_s"].as_f64().unwrap_or(0.0)))
                            .monospace(),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{:.2} / {:.2} ms",
                            e["paint_mean_ms"].as_f64().unwrap_or(0.0),
                            e["paint_max_ms"].as_f64().unwrap_or(0.0)
                        ))
                        .monospace(),
                    );
                    ui.end_row();
                }
            });
    }

    fn job_list(&mut self, ui: &mut egui::Ui, jobs: &[Arc<Job>]) {
        if jobs.is_empty() {
            return;
        }
        if self
            .selected
            .is_none_or(|id| !jobs.iter().any(|j| j.id == id))
        {
            self.selected = jobs.first().map(|j| j.id);
        }
        egui::ScrollArea::vertical()
            .id_source("develop-jobs")
            .max_height(90.0)
            .show(ui, |ui| {
                for j in jobs {
                    ui.horizontal(|ui| {
                        let (ink, word) = status_look(&j.status());
                        ui.label(RichText::new("●").color(ink));
                        if ui
                            .selectable_label(
                                self.selected == Some(j.id),
                                format!("{}  ·  {word}  ·  {:.0} s", j.title, j.seconds()),
                            )
                            .clicked()
                        {
                            self.selected = Some(j.id);
                        }
                        if j.running() && ui.small_button("Cancel").clicked() {
                            j.cancel();
                        }
                    });
                }
            });
    }

    fn log(&mut self, ui: &mut egui::Ui, jobs: &[Arc<Job>]) {
        let Some(job) = self
            .selected
            .and_then(|id| jobs.iter().find(|j| j.id == id))
        else {
            return;
        };
        let (lines, _) = job.lines(0);
        ui.separator();
        // Only the rows in view are laid out: a build log runs to thousands of lines.
        let row = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::vertical()
            .id_source(("develop-log", job.id))
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show_rows(ui, row, lines.len(), |ui, range| {
                for l in &lines[range] {
                    let ink =
                        if l.starts_with("error") || l.starts_with('✗') || l.contains("FAILED") {
                            RED
                        } else if l.starts_with("warning") {
                            AMBER
                        } else if l.starts_with('$') {
                            DIM
                        } else {
                            FG
                        };
                    ui.label(RichText::new(l).monospace().color(ink));
                }
            });
    }
}

fn status_look(s: &Status) -> (Color32, &'static str) {
    match s {
        Status::Running => (AMBER, "running"),
        Status::Done => (TEAL, "done"),
        Status::Failed(_) => (RED, "failed"),
        Status::Cancelled => (DIM, "cancelled"),
    }
}
