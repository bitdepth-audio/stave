//! The selected track's live insert chain, parameter controls and scene memories.

use eframe::egui::{self, Align, Button, Color32, Layout, Rect, RichText, ScrollArea, Stroke, Vec2};

use super::{controls::short, Mixer};
use crate::session::{Kind, Track, SCENE_NAMES};
use crate::studio::{self, InsertParameter, Shared, Snapshot};
use crate::theme::*;

impl Mixer {
    pub fn effects(&mut self, parent: &mut egui::Ui, area: Rect, s: &Snapshot, st: &Shared) {
        let mut ui = parent.child_ui(area.shrink2(Vec2::new(12.0, 6.0)), Layout::top_down(Align::Min));
        ui.set_clip_rect(parent.clip_rect().intersect(area));
        ui.spacing_mut().item_spacing = Vec2::new(7.0, 5.0);
        let Some(track) = s.tracks.iter().find(|t| Some(t.id) == s.selected) else {
            ui.centered_and_justified(|ui| ui.label("Select a track to edit its effects."));
            return;
        };
        let editable = track.frozen.is_none() && s.busy != studio::RENDERING;
        ui.push_id((&s.folder, track.id, "effects"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 22.0;
                egui::ComboBox::from_id_source("effects-track")
                    .width(166.0)
                    .selected_text(RichText::new(short(&track.name, 28)).strong().color(track_color(track)))
                    .show_ui(ui, |ui| {
                        for t in &s.tracks {
                            if ui.selectable_label(t.id == track.id, &t.name).clicked() {
                                studio::select(st, t.id);
                            }
                        }
                    });
                if track.frozen.is_some() {
                    ui.label(RichText::new("Frozen").color(AMBER))
                        .on_hover_text("Unfreeze the track to edit its effects.");
                }
                if !track.inserts.is_empty() {
                    ui.separator();
                    self.scenes(ui, track, st, editable);
                }
            });

            ScrollArea::horizontal().id_source("chain").auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let source = match track.kind {
                        Kind::Audio if track.parked_plugin_input.is_some() => "Output parked",
                        Kind::Audio => "Audio",
                        Kind::Midi => "MIDI",
                        Kind::Return => "Sends",
                    };
                    let source_label = track.plugin_input.map_or_else(|| source.to_string(), |input| {
                        format!("Plugin input {}", super::plugin_outputs::pair(input.bus))
                    });
                    ui.label(RichText::new(source_label).small().color(DIM));
                    let focused = track
                        .inserts
                        .iter()
                        .find(|i| Some(i.uid) == self.focus)
                        .or(track.inserts.first())
                        .map(|i| i.uid);
                    for ins in &track.inserts {
                        arrow(ui);
                        let loaded = s.plugins.contains_key(&ins.uid);
                        let label = if !loaded {
                            format!("{} · offline", ins.name)
                        } else if ins.bypass {
                            format!("{} · off", ins.name)
                        } else {
                            ins.name.clone()
                        };
                        let selected = focused == Some(ins.uid);
                        if ui
                            .add(block(&label, selected, if ins.bypass || !loaded { DIM } else { FG }))
                            .on_hover_text(format!("Edit {} ({})", ins.name, ins.vendor))
                            .clicked()
                        {
                            self.focus = Some(ins.uid);
                        }
                    }
                    let split = track.split_instrument().is_some();
                    let add = ui.add_enabled(editable && !split, Button::new("+ Insert"));
                    let add = if split {
                        add.on_disabled_hover_text("Add effects on the receiving audio channels while the instrument is split.")
                    } else { add };
                    if add.clicked() {
                        self.pick_insert(st, track.id, add.rect.left_top());
                    }
                    if let Some(hw) = &track.insert {
                        arrow(ui);
                        ui.label(RichText::new(format!("{} to {}", hw.send, hw.ret)).small().color(DIM));
                    }
                    arrow(ui);
                    let destination = if track.split_instrument().is_some() { "Output channels" } else { track.output.as_deref().unwrap_or("Main") };
                    ui.label(RichText::new(destination).small().color(DIM));
                });
            });
            ui.separator();
            let insert = track.inserts.iter().find(|i| Some(i.uid) == self.focus).or(track.inserts.first());
            let Some(ins) = insert else {
                let hint = if track.kind == Kind::Midi {
                    "Use + Insert to add an instrument in the first slot. Its effects follow it."
                } else {
                    "This track has no inserts. Use + Insert to add a plugin."
                };
                ui.label(RichText::new(hint).color(DIM));
                return;
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(&ins.name).strong().size(16.0));
                if !ins.vendor.is_empty() {
                    ui.label(RichText::new(&ins.vendor).small().color(DIM));
                }
                let bypass = Button::new(if ins.bypass { "Bypassed" } else { "Bypass" }).selected(ins.bypass);
                if ui.add_enabled(editable, bypass).on_hover_text("Toggle this insert in the audio path").clicked() {
                    studio::toggle_bypass(st, ins.uid);
                }
                if track.automation.iter().any(|e| {
                    e.plays() && matches!(e.param, crate::automation::Param::Plugin { insert, .. } if insert == ins.uid)
                }) {
                    ui.label(RichText::new("Automation").small().color(AMBER)).on_hover_text(
                        "Active track envelopes drive their parameters during playback, including after scene recall.",
                    );
                }
                if let Some(labels) = s.plugins.get(&ins.uid).filter(|l| !l.presets.is_empty()) {
                    ui.add_enabled_ui(editable, |ui| {
                        ui.menu_button("Presets", |ui| {
                            ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                for (index, name) in labels.presets.iter().enumerate() {
                                    if ui.button(name).clicked() {
                                        studio::apply_plugin_preset(st, ins.uid, index);
                                        ui.close_menu();
                                    }
                                }
                            });
                        });
                    });
                }
            });
            if s.blocked.contains(&ins.plugin) {
                ui.label(RichText::new("Safe mode disabled this plugin.").color(AMBER));
                if ui.button("Retry plugin").clicked() {
                    studio::allow_plugin(st, &ins.plugin);
                }
                return;
            }
            let Some(labels) = s.plugins.get(&ins.uid) else {
                ui.label(
                    RichText::new("Plugin unavailable. Check Audio settings and the installed plugin.").color(DIM),
                );
                return;
            };
            if labels.visible_params.is_empty() {
                ui.label(RichText::new("This plugin exposes no host parameters.").color(DIM));
                return;
            }
            ui.push_id(ins.uid, |ui| {
                let columns = (ui.available_width() / 180.0).floor().clamp(1.0, 6.0) as usize;
                let indices = &labels.visible_params;
                ScrollArea::vertical().id_source("parameters").auto_shrink([false, false]).show_rows(
                    ui,
                    62.0,
                    indices.len().div_ceil(columns),
                    |ui, rows| {
                        let visible = &indices[rows.start * columns..(rows.end * columns).min(indices.len())];
                        match studio::parameter_rows(st, track.id, ins.uid, visible) {
                            Ok(params) => {
                                for row in params.chunks(columns) {
                                    // Keep interaction IDs stable while scrolling or changing the panel width.
                                    let row_id = ui.id().with(("row", row[0].index));
                                    ui.push_id(row_id, |ui| {
                                        ui.columns(columns, |cells| {
                                            for (cell, p) in cells.iter_mut().zip(row) {
                                                cell.set_min_height(62.0);
                                                let next = cell.push_id(p.index, |ui| parameter(ui, p, editable)).inner;
                                                if let Some(v) = next {
                                                    if let Err(e) =
                                                        studio::set_insert_parameter(st, track.id, ins.uid, p.index, v)
                                                    {
                                                        self.error = Some(e);
                                                    }
                                                }
                                            }
                                        })
                                    });
                                }
                            }
                            Err(e) => {
                                ui.label(RichText::new(e).color(DIM));
                            }
                        }
                    },
                );
            });
        });
    }

    fn scenes(&mut self, ui: &mut egui::Ui, track: &Track, st: &Shared, editable: bool) {
        ui.label(RichText::new("Scenes").small().color(DIM));
        ui.add_enabled_ui(editable, |ui| {
            ui.horizontal(|ui| {
                for (slot, name) in SCENE_NAMES.iter().enumerate() {
                    let stored = track.fx_scenes[slot].is_some();
                    let tip = if track.last_scene == Some(slot) && stored {
                        format!("Recall {name} (last used). Store… replaces the saved sound.")
                    } else if stored {
                        format!("Recall {name}")
                    } else {
                        format!("Store this track’s current sound in {name}")
                    };
                    let text = if stored { name.to_string() } else { format!("+ {name}") };
                    if ui
                        .add(block(&text, track.last_scene == Some(slot), if stored { FG } else { DIM }))
                        .on_hover_text(tip)
                        .clicked()
                    {
                        let result = if stored {
                            studio::recall_scene(st, track.id, slot)
                        } else {
                            studio::store_scene(st, track.id, slot)
                        };
                        if let Err(e) = result {
                            self.error = Some(e);
                        }
                    }
                }
                ui.menu_button("Store…", |ui| {
                    for (slot, name) in SCENE_NAMES.iter().enumerate() {
                        let verb = if track.fx_scenes[slot].is_some() { "Replace" } else { "Store" };
                        if ui.button(format!("{verb} {name}")).clicked() {
                            if let Err(e) = studio::store_scene(st, track.id, slot) {
                                self.error = Some(e);
                            }
                            ui.close_menu();
                        }
                    }
                });
            });
        });
    }
}

fn arrow(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(13.0, 14.0), egui::Sense::hover());
    let end = rect.center() + Vec2::new(5.0, 0.0);
    ui.painter().arrow(end - Vec2::new(10.0, 0.0), Vec2::new(10.0, 0.0), Stroke::new(1.0, DIM));
}

fn block(label: &str, selected: bool, ink: Color32) -> Button<'_> {
    Button::new(RichText::new(label).color(if selected { TEAL } else { ink }).strong())
        .min_size(Vec2::new(0.0, 23.0))
        .fill(if selected { Color32::from_rgb(18, 49, 50) } else { RAISE })
        .stroke(Stroke::new(1.0, if selected { TEAL.gamma_multiply(0.7) } else { LINE }))
}

/// Sliders operate in host-normalized space. Readouts come from each plugin's formatter.
fn parameter(ui: &mut egui::Ui, p: &InsertParameter, editable: bool) -> Option<f64> {
    let width = ui.available_width();
    ui.spacing_mut().item_spacing.y = 1.0;
    ui.add(egui::Label::new(RichText::new(&p.name).color(DIM)).truncate(true));
    ui.add(egui::Label::new(RichText::new(&p.display).monospace().size(14.0)).truncate(true));
    ui.spacing_mut().slider_width = (width - 5.0).max(24.0);
    let mut value = p.value;
    let mut slider = egui::Slider::new(&mut value, 0.0..=1.0).show_value(false).smart_aim(false);
    if p.steps > 0 {
        slider = slider.step_by(1.0 / f64::from(p.steps));
    }
    let response = ui
        .add_enabled(editable && !p.read_only, slider)
        .on_hover_text(format!("{} · {}\nDouble-click to reset", p.name, p.display))
        .on_disabled_hover_text(if p.read_only {
            "Read-only parameter"
        } else {
            "Editing is unavailable while frozen or rendering"
        });
    if response.double_clicked() {
        Some(p.default)
    } else {
        response.changed().then_some(value)
    }
}
