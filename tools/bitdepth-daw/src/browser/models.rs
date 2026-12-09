//! The browser's Amp models place: every `.nam` and `.replica.json` Bloom
//! finds (models/library.rs), grouped by the gear they model, each with a
//! compact second line (network, rate, gear, tone, ESR); then the
//! captures' impulse responses; then the folders read, where one can be
//! added or removed.
//!
//! Drag a model onto a track: Replica plays it there (on a new track if
//! dropped in empty space). Double-click: on the selected track. A track
//! that already has Replica loads the new model into it, so models can be
//! auditioned one after another; hold ⌥ to add another Replica instead.
//! An impulse response goes the same ways into Replica's IR slot.

use std::path::Path;
use std::sync::{mpsc, Arc};

use eframe::egui::{self, pos2, Align2, FontId, RichText, Sense, Vec2};

use super::{Browser, Payload};
use crate::models::meta::GROUPS;
use crate::models::{Listing, ModelMeta};
use crate::studio::{self, AmpTarget, Shared, Snapshot};
use crate::theme::*;

const ROW_H: f32 = 32.0;

/// The listing: being read, or read.
pub enum ModelIndex {
    Loading(mpsc::Receiver<Listing>),
    Ready(Arc<Listing>),
}

/// What a double-click plays: a model or a response.
enum Play<'a> {
    Model(&'a Path),
    Ir(&'a Path),
}

impl Browser {
    /// The Amp models place; returns an error to show.
    pub(super) fn models(
        &mut self,
        ui: &mut egui::Ui,
        st: &Shared,
        s: &Snapshot,
    ) -> Option<String> {
        let index = self.models.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let st = st.clone();
            std::thread::spawn(move || {
                let _ = tx.send(studio::model_listing(&st));
            });
            ModelIndex::Loading(rx)
        });
        if let ModelIndex::Loading(rx) = index {
            match rx.try_recv() {
                Ok(l) => *index = ModelIndex::Ready(Arc::new(l)),
                Err(_) => {
                    ui.label(RichText::new("Reading models…").color(DIM));
                    return None;
                }
            }
        }
        let ModelIndex::Ready(listing) = index else {
            return None;
        };
        let listing = listing.clone();
        let query = self.query.clone();
        let mut err = None;
        let hits: Vec<&ModelMeta> = listing
            .models
            .iter()
            .filter(|m| {
                super::places::matches(
                    &format!(
                        "{} {} {} {}",
                        m.name,
                        m.detail(),
                        m.group(),
                        m.path.display()
                    ),
                    &query,
                )
            })
            .collect();
        if listing.models.is_empty() {
            ui.label(RichText::new("No amp models yet. Put .nam files in ~/Documents/NAM, add a folder below, or capture your own (Capture Hardware).").color(DIM).small());
        }
        for group in GROUPS {
            let items: Vec<&ModelMeta> = hits
                .iter()
                .copied()
                .filter(|m| m.group() == group)
                .collect();
            if items.is_empty() {
                continue;
            }
            egui::CollapsingHeader::new(RichText::new(format!("{group}  ·  {}", items.len())).color(FG)).id_source(("models-group", group)).default_open(true).show(ui, |ui| {
                for m in items {
                    let hover = format!("{}\nDrag onto a track, or double-click to play it on the selected track.\nA track with Replica loads it there; hold ⌥ to add another Replica.", m.path.display());
                    if let Some(e) = self.model_row(ui, &m.name, &m.detail(), m.error.is_some(), &hover, Payload::Model(m.path.clone()), Play::Model(&m.path), st, s) {
                        err = Some(e);
                    }
                }
            });
        }
        let irs: Vec<_> = listing
            .irs
            .iter()
            .filter(|i| super::places::matches(&i.name, &query))
            .collect();
        if !irs.is_empty() {
            egui::CollapsingHeader::new(RichText::new(format!("Impulse responses  ·  {}", irs.len())).color(FG)).id_source("models-irs").default_open(true).show(ui, |ui| {
                for i in irs {
                    let detail = i.seconds.map_or_else(|| "WAV".to_string(), |s| format!("WAV · {:.0} ms", s * 1000.0));
                    let hover = format!("{}\nDrag onto a track, or double-click: Replica's impulse response (a cab, a room).", i.path.display());
                    if let Some(e) = self.model_row(ui, &i.name, &detail, false, &hover, Payload::Ir(i.path.clone()), Play::Ir(&i.path), st, s) {
                        err = Some(e);
                    }
                }
            });
        }
        ui.add_space(6.0);
        egui::CollapsingHeader::new(RichText::new("Folders").color(DIM))
            .id_source("models-folders")
            .default_open(false)
            .show(ui, |ui| {
                for f in &listing.folders {
                    let there = f.path.is_dir();
                    let label = format!(
                        "{}{}",
                        f.path.display(),
                        if f.depth == 0 { "  (top level)" } else { "" }
                    );
                    let r = ui.add(
                        egui::Label::new(RichText::new(label).small().color(if there {
                            FG
                        } else {
                            DIM
                        }))
                        .truncate(true)
                        .sense(Sense::click()),
                    );
                    if f.added {
                        r.context_menu(|ui| {
                            if ui.button("Remove from Amp models").clicked() {
                                let next: Vec<_> = studio::model_folders(st)
                                    .into_iter()
                                    .filter(|p| *p != f.path)
                                    .collect();
                                err = studio::set_model_folders(st, next).err();
                                self.models = None;
                                ui.close_menu();
                            }
                        });
                    }
                }
                if ui
                    .small_button("+ Add model folder…")
                    .on_hover_text("Read .nam and .replica.json files from another folder too")
                    .clicked()
                {
                    if let Some(dir) = crate::finder::FileDialog::new()
                        .set_title("Add a Folder of Amp Models")
                        .pick_folder()
                    {
                        let mut next = studio::model_folders(st);
                        next.push(dir);
                        err = studio::set_model_folders(st, next).err();
                        self.models = None;
                    }
                }
            });
        err
    }

    /// One two-line row: the name, and the detail under it, small.
    #[allow(clippy::too_many_arguments)]
    fn model_row(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        detail: &str,
        bad: bool,
        hover: &str,
        drag: Payload,
        play: Play<'_>,
        st: &Shared,
        s: &Snapshot,
    ) -> Option<String> {
        let (rect, r) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), ROW_H),
            Sense::click_and_drag(),
        );
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        if r.hovered() {
            p.rect_filled(rect, 3.0, HOVER);
        }
        p.text(
            pos2(rect.left() + 6.0, rect.top() + 9.0),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(12.5),
            if bad { RED } else { FG },
        );
        p.text(
            pos2(rect.left() + 6.0, rect.top() + 23.0),
            Align2::LEFT_CENTER,
            detail,
            FontId::monospace(10.0),
            DIM,
        );
        let r = r.on_hover_text(hover);
        if r.drag_started() {
            self.dragging = Some(drag);
        }
        if !r.double_clicked() {
            return None;
        }
        let target = s
            .selected
            .filter(|id| s.tracks.iter().any(|t| t.id == *id))
            .map_or(AmpTarget::NewTrack, AmpTarget::Track);
        let stack = ui.input(|i| i.modifiers.alt);
        let placed = match play {
            Play::Model(m) => studio::play_amp(st, target, Some(m), None, stack),
            Play::Ir(i) => studio::play_amp(st, target, None, Some(i), stack),
        };
        match placed {
            Ok(p) => {
                self.open_device = Some(p.uid);
                None
            }
            Err(e) => Some(e),
        }
    }
}
