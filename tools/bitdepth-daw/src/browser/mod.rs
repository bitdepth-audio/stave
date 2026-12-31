//! The browser (⌥⌘B), a sidebar like Ableton's: places down the top (the
//! project's own audio, captures, amp models, the sample library folders,
//! plugins), a search field, and what the chosen place holds — a folder
//! tree, or every matching file when searching. Click a file to preview
//! it; drag a file onto the arrangement to import it, a plugin onto a
//! track to insert it, or an amp model onto a track to play it through
//! Replica (see `drop.rs`, which also takes Finder's drops, and
//! `models.rs`, the Amp models place).

pub mod drop;
mod models;
pub mod places;
pub mod preview;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{self, RichText, Sense, Stroke};

use crate::studio::{self, Installed, Shared, Snapshot};
use crate::theme::*;
use places::{Entry, Place};
use preview::Preview;

const ROW_H: f32 = 18.0;

/// What is being dragged out of the browser.
#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    Audio(PathBuf),
    Plugin {
        id: String,
        name: String,
    },
    /// An amp model (`.nam`, `.replica.json`): Replica plays it.
    Model(PathBuf),
    /// An impulse response for Replica's IR slot.
    Ir(PathBuf),
}

impl Payload {
    pub fn name(&self) -> String {
        match self {
            Payload::Audio(p) => p
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            Payload::Plugin { name, .. } => name.clone(),
            Payload::Model(p) => crate::models::meta::file_title(p),
            Payload::Ir(p) => p
                .file_stem()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        }
    }
}

/// A place's files for searching: being gathered, or gathered.
enum Index {
    Loading(mpsc::Receiver<Vec<Entry>>),
    Ready(Vec<Entry>),
}

#[derive(Default)]
pub struct Browser {
    pub open: bool,
    place: usize,
    query: String,
    expanded: HashSet<PathBuf>,
    listings: HashMap<PathBuf, Vec<Entry>>,
    indexes: HashMap<PathBuf, Index>,
    /// The library folders and preview level, read from prefs on first show.
    roots: Option<Vec<PathBuf>>,
    level_db: f32,
    plugins: Option<Vec<Installed>>,
    /// The project the listings were read for.
    project: String,
    pub preview: Preview,
    pub dragging: Option<Payload>,
    /// Imports running on their own threads.
    imports: Vec<mpsc::Receiver<Result<u32, String>>>,
    /// The Amp models place's listing.
    models: Option<models::ModelIndex>,
    /// Presets, read on a loader thread (only headers and Info chunks).
    presets: Option<PresetIndex>,
    presets_all: bool,
    /// A plugin just put on a track (a model played): the window opens it
    /// in the device dock.
    pub open_device: Option<u32>,
}

enum PresetIndex {
    Loading(mpsc::Receiver<Vec<crate::presets::PresetEntry>>),
    Ready(Vec<crate::presets::PresetEntry>),
}

impl Browser {
    /// Import `path` on its own thread (decoding a long file takes a while).
    pub fn import(&mut self, st: &Shared, path: PathBuf, track: Option<u32>, beat: f64) {
        let (tx, rx) = mpsc::channel();
        let st = st.clone();
        std::thread::spawn(move || {
            let _ = tx.send(studio::import(&st, &path, track, beat));
        });
        self.imports.push(rx);
    }

    /// Read the library folders, preview level and plugins again (settings
    /// were imported or reset, or the plug-ins rescanned).
    pub fn reload(&mut self) {
        self.roots = None;
        self.plugins = None;
    }

    /// Once a frame, open or not: finished imports, the preview. Returns an error to show.
    pub fn poll(&mut self, s: &Snapshot) -> Option<String> {
        let mut err = None;
        self.imports.retain(|rx| match rx.try_recv() {
            Ok(r) => {
                err = r.err().or(err.take());
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => false,
        });
        if s.folder != self.project {
            // Another project: its own samples.
            self.project.clone_from(&s.folder);
            self.listings.clear();
            self.indexes.clear();
        }
        self.preview.poll(s, self.level_db).or(err)
    }

    /// Forget every listing (files come and go).
    fn refresh(&mut self) {
        self.listings.clear();
        self.indexes.clear();
        self.plugins = None;
        self.models = None;
        self.presets = None;
    }

    /// Draw the sidebar; returns an error to show.
    pub fn show(&mut self, ctx: &egui::Context, s: &Snapshot, st: &Shared) -> Option<String> {
        let mut err = None;
        if self.roots.is_none() {
            let (roots, db) = studio::library(st);
            self.roots = Some(roots);
            self.level_db = db;
        }
        let roots = self.roots.clone().unwrap_or_default();
        let all = places::places(Path::new(&s.folder), &crate::projects::captures(), &roots);
        let on_models = all.get(self.place) == Some(&Place::Models);
        self.place = self.place.min(all.len() - 1);
        let frame = egui::Frame::none()
            .fill(PANEL)
            .stroke(Stroke::new(1.0_f32, LINE))
            .inner_margin(egui::Margin::same(6.0));
        egui::SidePanel::left("browser")
            .resizable(true)
            .default_width(250.0)
            .min_width(180.0)
            .frame(frame)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Search")
                            .desired_width(ui.available_width() - 58.0),
                    );
                    if ui
                        .small_button("Rescan")
                        .on_hover_text("Read the folders again")
                        .clicked()
                    {
                        self.refresh();
                    }
                });
                ui.add_space(4.0);
                let mut remove = None;
                for (i, p) in all.iter().enumerate() {
                    let r = ui.selectable_label(
                        self.place == i,
                        RichText::new(p.name()).color(if self.place == i { FG } else { DIM }),
                    );
                    if r.clicked() {
                        self.place = i;
                    }
                    if let Place::Folder { path, .. } = p {
                        let r = r.on_hover_text(path.display().to_string());
                        if roots.contains(path) {
                            r.context_menu(|ui| {
                                if ui.button("Remove from places").clicked() {
                                    remove = Some(path.clone());
                                    ui.close_menu();
                                }
                            });
                        }
                    }
                }
                if !on_models
                    && ui
                        .small_button("+ Add folder…")
                        .on_hover_text("Add a sample folder to the places")
                        .clicked()
                {
                    if let Some(dir) = crate::finder::FileDialog::new()
                        .set_title("Add a Folder to the Browser")
                        .pick_folder()
                    {
                        let mut next = roots.clone();
                        next.push(dir);
                        err = self.set_roots(st, next).err();
                    }
                }
                if let Some(gone) = remove {
                    err = self
                        .set_roots(st, roots.iter().filter(|r| **r != gone).cloned().collect())
                        .err();
                }
                ui.separator();
                egui::TopBottomPanel::bottom("browser-footer")
                    .frame(egui::Frame::none())
                    .show_inside(ui, |ui| {
                        if let Some(e) = self.footer(ui, st) {
                            err = Some(e);
                        }
                    });
                let scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
                match all[self.place].clone() {
                    Place::Plugins => {
                        scroll.show(ui, |ui| self.plugins(ui, st));
                    }
                    Place::Models => {
                        if let Some(e) = scroll.show(ui, |ui| self.models(ui, st, s)).inner {
                            err = Some(e);
                        }
                    }
                    Place::Presets => {
                        if let Some(e) = scroll.show(ui, |ui| self.presets(ui, st, s)).inner {
                            err = Some(e);
                        }
                    }
                    Place::Folder { path, .. } if self.query.trim().is_empty() => {
                        scroll.show(ui, |ui| self.tree(ui, &path, 0, s));
                    }
                    Place::Folder { path, .. } => self.search(ui, scroll, &path, s),
                }
            });
        err
    }

    fn set_roots(&mut self, st: &Shared, roots: Vec<PathBuf>) -> Result<(), String> {
        self.roots = Some(roots.clone());
        studio::set_library(st, roots)
    }

    /// The preview level and Stop, and imports in progress.
    fn footer(&mut self, ui: &mut egui::Ui, st: &Shared) -> Option<String> {
        ui.add_space(4.0);
        let mut err = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Preview").color(DIM));
            let r = ui.add(
                egui::Slider::new(&mut self.level_db, -60.0..=0.0)
                    .suffix(" dB")
                    .show_value(true),
            );
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                err = studio::set_preview_level(st, self.level_db).err();
            }
            if self.preview.file.is_some()
                && ui
                    .small_button("■")
                    .on_hover_text("Stop the preview")
                    .clicked()
            {
                self.preview.stop();
            }
        });
        if !self.imports.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Importing {} file{}…",
                    self.imports.len(),
                    if self.imports.len() == 1 { "" } else { "s" }
                ))
                .color(AMBER),
            );
        }
        err
    }

    /// One file or folder row; files preview on click and drag out.
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        e: &Entry,
        depth: usize,
        detail: Option<&str>,
        s: &Snapshot,
    ) {
        let playing = self.preview.file.as_deref() == Some(e.path.as_path());
        let open = self.expanded.contains(&e.path);
        let icon = if e.dir {
            if open {
                "▾ "
            } else {
                "▸ "
            }
        } else {
            "♪ "
        };
        let mut text =
            RichText::new(format!("{}{icon}{}", "   ".repeat(depth), e.name)).color(if playing {
                TEAL
            } else if e.dir {
                FG
            } else {
                DIM
            });
        if !e.dir {
            text = text.monospace().size(CONTROL);
        }
        // Rows keep one height, so a long search result list scrolls by row.
        let r = ui
            .horizontal(|ui| {
                ui.set_min_height(ROW_H);
                ui.add(
                    egui::Label::new(text)
                        .truncate(true)
                        .sense(Sense::click_and_drag()),
                )
            })
            .inner;
        let r = match detail {
            Some(d) => r.on_hover_text(d),
            None => r,
        };
        if e.dir {
            if r.clicked() && !self.expanded.remove(&e.path) {
                self.expanded.insert(e.path.clone());
            }
            return;
        }
        if r.clicked() {
            if playing {
                self.preview.stop()
            } else {
                self.preview.play(&e.path, s)
            }
        }
        if r.drag_started() {
            self.dragging = Some(Payload::Audio(e.path.clone()));
        }
    }

    fn tree(&mut self, ui: &mut egui::Ui, dir: &Path, depth: usize, s: &Snapshot) {
        let entries = self
            .listings
            .entry(dir.to_path_buf())
            .or_insert_with(|| places::list(dir))
            .clone();
        if entries.is_empty() && depth == 0 {
            ui.label(RichText::new("No audio here yet.").color(DIM));
        }
        for e in &entries {
            self.row(ui, e, depth, None, s);
            if e.dir && self.expanded.contains(&e.path) {
                self.tree(ui, &e.path, depth + 1, s);
            }
        }
    }

    fn presets(&mut self, ui: &mut egui::Ui, st: &Shared, s: &Snapshot) -> Option<String> {
        let index = self.presets.get_or_insert_with(|| {
            let (folders, plugins) = studio::preset_index_sources(st);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::presets::index(&folders, &plugins));
            });
            PresetIndex::Loading(rx)
        });
        if let PresetIndex::Loading(rx) = index {
            match rx.try_recv() {
                Ok(items) => *index = PresetIndex::Ready(items),
                Err(_) => {
                    ui.label(RichText::new("Reading presets…").color(DIM));
                    return None;
                }
            }
        }
        let PresetIndex::Ready(items) = index else {
            return None;
        };
        ui.horizontal(|ui| {
            if ui
                .selectable_label(!self.presets_all, "Selected track")
                .clicked()
            {
                self.presets_all = false;
            }
            if ui.selectable_label(self.presets_all, "All").clicked() {
                self.presets_all = true;
            }
        });
        let selected_plugins: HashSet<&str> = s
            .selected
            .and_then(|id| s.tracks.iter().find(|t| t.id == id))
            .into_iter()
            .flat_map(|t| t.inserts.iter().map(|i| i.name.as_str()))
            .collect();
        let query = self.query.clone();
        let filtered: Vec<_> = items
            .iter()
            .filter(|p| {
                (self.presets_all
                    || p.plugin
                        .as_deref()
                        .is_some_and(|n| selected_plugins.contains(n)))
                    && places::matches(
                        &format!(
                            "{} {} {} {}",
                            p.name,
                            p.plugin.as_deref().unwrap_or("Unknown plugin"),
                            p.path.display(),
                            p.class_id.as_deref().unwrap_or("")
                        ),
                        &query,
                    )
            })
            .collect();
        if filtered.is_empty() {
            ui.label(
                RichText::new(
                    "No presets found. Add a folder with .vstpreset, .fxp or .fxb files.",
                )
                .color(DIM),
            );
        }
        let mut groups =
            std::collections::BTreeMap::<String, Vec<&crate::presets::PresetEntry>>::new();
        for item in filtered {
            groups
                .entry(
                    item.plugin
                        .clone()
                        .unwrap_or_else(|| "Other / unmatched VST2".into()),
                )
                .or_default()
                .push(item);
        }
        let mut err = None;
        for (plugin, entries) in groups {
            egui::CollapsingHeader::new(
                RichText::new(format!("{plugin}  ·  {}", entries.len())).color(FG),
            )
            .id_source(("presets-group", plugin.clone()))
            .default_open(true)
            .show(ui, |ui| {
                for item in entries {
                    let label = if item.loadable { FG } else { DIM };
                    let response = ui
                        .add(
                            egui::Label::new(RichText::new(&item.name).color(label))
                                .truncate(true)
                                .sense(if item.loadable {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                }),
                        )
                        .on_hover_text(
                            item.reason
                                .as_deref()
                                .unwrap_or(&item.path.display().to_string()),
                        );
                    if response.clicked() {
                        let target = s
                            .selected
                            .and_then(|selected| s.tracks.iter().find(|t| t.id == selected))
                            .and_then(|track| {
                                track.inserts.iter().find(|insert| insert.name == plugin)
                            })
                            .map(|insert| insert.uid);
                        if let Some(uid) = target {
                            err = studio::load_plugin_preset(st, uid, item.path.clone())
                                .err()
                                .or(err.take());
                        } else {
                            err = Some(format!(
                                "Select a track with the {plugin} plugin to load this preset"
                            ));
                        }
                    }
                }
            });
        }
        ui.separator();
        let folders = studio::settings(st).preset_folders;
        let mut next = None;
        for folder in &folders {
            ui.label(
                RichText::new(folder.display().to_string())
                    .small()
                    .color(DIM),
            )
            .context_menu(|ui| {
                if ui.button("Remove preset folder").clicked() {
                    next = Some(folders.iter().filter(|p| *p != folder).cloned().collect());
                    ui.close_menu();
                }
            });
        }
        if ui.small_button("+ Add preset folder…").clicked() {
            if let Some(folder) = crate::finder::FileDialog::new()
                .set_title("Add a Folder of Presets")
                .pick_folder()
            {
                let mut roots = folders.clone();
                roots.push(folder);
                next = Some(roots);
            }
        }
        if let Some(roots) = next {
            err = studio::set_preset_folders(st, roots).err();
            self.presets = None;
        }
        err
    }

    /// Every file under `root` matching the search (gathered in the background).
    fn search(&mut self, ui: &mut egui::Ui, scroll: egui::ScrollArea, root: &Path, s: &Snapshot) {
        let index = self.indexes.entry(root.to_path_buf()).or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let r = root.to_path_buf();
            std::thread::spawn(move || {
                let _ = tx.send(places::walk(&r));
            });
            Index::Loading(rx)
        });
        if let Index::Loading(rx) = index {
            match rx.try_recv() {
                Ok(all) => *index = Index::Ready(all),
                Err(_) => {
                    ui.label(RichText::new("Searching…").color(DIM));
                    return;
                }
            }
        }
        let Index::Ready(all) = index else { return };
        let query = self.query.clone();
        let hits: Vec<Entry> = all
            .iter()
            .filter(|e| {
                places::matches(
                    &e.path
                        .strip_prefix(root)
                        .unwrap_or(&e.path)
                        .to_string_lossy(),
                    &query,
                )
            })
            .cloned()
            .collect();
        ui.label(
            RichText::new(format!("{} found", hits.len()))
                .small()
                .color(DIM),
        );
        // Only the rows on screen are laid out (a library holds thousands).
        scroll.show_rows(ui, ROW_H, hits.len(), |ui, range| {
            for e in &hits[range] {
                let dir = e
                    .path
                    .parent()
                    .and_then(|p| p.strip_prefix(root).ok())
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                self.row(ui, e, 0, Some(&dir), s);
            }
        });
    }

    fn plugins(&mut self, ui: &mut egui::Ui, st: &Shared) {
        let list = self
            .plugins
            .get_or_insert_with(|| studio::installed(st))
            .clone();
        for p in list
            .iter()
            .filter(|p| places::matches(&format!("{} {}", p.name, p.vendor), &self.query))
        {
            let label = RichText::new(p.name.clone()).color(if p.bitdepth { TEAL } else { FG });
            let r = ui
                .add(egui::Label::new(label).truncate(true).sense(Sense::drag()))
                .on_hover_text(format!(
                    "{} · {}\nDrag onto a track to insert it.",
                    p.vendor, p.format
                ));
            if r.drag_started() {
                self.dragging = Some(Payload::Plugin {
                    id: p.id.clone(),
                    name: p.name.clone(),
                });
            }
        }
    }
}
