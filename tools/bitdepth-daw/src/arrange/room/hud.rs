//! 2D HUD overlays for the 3D Studio Room: top-left filter pills + bay breadcrumb,
//! non-overlapping floating instrument labels, empty/filtered room hints, and the
//! bottom action bar + `+ Add Instrument` popup.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Stroke, Vec2};

use super::clusters::RoomFilter;
use super::desk::DeskPart;
use super::{RoomHit, RoomView};
use crate::keys::{Command, Keymap};
use crate::session::{Kind, Track};
use crate::studio::{self, Installed, Shared, Snapshot};
use crate::theme::{AMBER, DIM, FG, GROUND, HOVER, LINE, PANEL, RAISE, ROSE, TEAL, VIOLET};

pub(super) struct LabelMeta {
    pub(super) selected: bool,
    pub(super) hovered: bool,
    pub(super) active: bool,
    pub(super) label: String,
    pub(super) color: Color32,
}

impl RoomView {
    pub(super) fn paint_floating_labels(
        &self,
        painter: &egui::Painter,
        canvas_rect: Rect,
        hits: &[RoomHit],
        meta: &[LabelMeta],
    ) {
        let show_all_labels = hits.len() <= 24;
        let safe_bounds = Rect::from_min_max(
            Pos2::new(
                canvas_rect.left() + 4.0,
                (canvas_rect.top() + 30.0).min(canvas_rect.bottom() - 4.0),
            ),
            Pos2::new(canvas_rect.right() - 4.0, canvas_rect.bottom() - 4.0),
        );
        if safe_bounds.width() <= 20.0 || safe_bounds.height() <= 16.0 {
            return;
        }
        let mut label_order: Vec<usize> = (0..hits.len()).collect();
        label_order.sort_by_key(|&idx| {
            let m = &meta[idx];
            let prio = if m.selected {
                0
            } else if m.hovered {
                1
            } else {
                2
            };
            (prio, idx)
        });
        let mut placed_labels: Vec<Rect> = Vec::new();
        for idx in label_order {
            let h = &hits[idx];
            let Some(pos) = h.anchor_top else { continue };
            if !safe_bounds.contains(pos) {
                continue;
            }
            let m = &meta[idx];
            if !show_all_labels && !m.selected && !m.hovered && !m.active {
                continue;
            }
            let label = truncate_chars(&m.label, if m.selected || m.hovered { 32 } else { 20 });
            let font = FontId::proportional(if m.selected || m.hovered { 11.5 } else { 10.0 });
            let galley = painter.layout_no_wrap(
                label,
                font,
                if m.selected || m.hovered { FG } else { DIM },
            );
            let pad = Vec2::new(7.0, 3.0);
            let size = galley.size() + pad * 2.0;
            if size.x > safe_bounds.width() || size.y > safe_bounds.height() {
                continue;
            }
            let mut center = pos - Vec2::new(0.0, 8.0);
            let clamp_pill = |c: Pos2| -> Rect {
                let half = size * 0.5;
                let cx = c.x.clamp(safe_bounds.left() + half.x, safe_bounds.right() - half.x);
                let cy = c.y.clamp(safe_bounds.top() + half.y, safe_bounds.bottom() - half.y);
                Rect::from_center_size(Pos2::new(cx, cy), size)
            };
            let mut pill = clamp_pill(center);
            let mut fits = !placed_labels.iter().any(|r| r.expand(2.0).intersects(pill));
            for _ in 0..2 {
                if fits {
                    break;
                }
                center.y -= size.y + 4.0;
                pill = clamp_pill(center);
                fits = !placed_labels.iter().any(|r| r.expand(2.0).intersects(pill));
            }
            if !fits {
                continue;
            }
            placed_labels.push(pill);
            let bg = if m.selected {
                Color32::from_rgba_unmultiplied(16, 36, 46, 225)
            } else {
                Color32::from_rgba_unmultiplied(12, 16, 25, if m.hovered { 225 } else { 175 })
            };
            let border = if m.selected {
                TEAL
            } else if m.hovered {
                m.color
            } else {
                LINE
            };
            painter.rect(pill, Rounding::same(4.0), bg, Stroke::new(1.0_f32, border));
            painter.galley(pill.min + pad, galley, FG);
        }
    }

    pub(super) fn paint_empty_or_filter_hint(
        &self,
        painter: &egui::Painter,
        full: Rect,
        canvas_rect: Rect,
        empty_session: bool,
        no_visible_items: bool,
    ) {
        if empty_session && canvas_rect.height() >= 48.0 {
            let prompt_y = (canvas_rect.bottom() - 48.0)
                .max(canvas_rect.top() + 34.0)
                .min(canvas_rect.bottom() - 28.0);
            let center_hint = Pos2::new(full.center().x, prompt_y);
            painter.text(
                center_hint,
                Align2::CENTER_CENTER,
                "Empty 3D Studio Room",
                FontId::proportional(14.0),
                FG,
            );
            if canvas_rect.height() >= 90.0 {
                painter.text(
                    center_hint + Vec2::new(0.0, 22.0),
                    Align2::CENTER_CENTER,
                    "Add an instrument below or drag any plugin from the Browser into the room",
                    FontId::proportional(11.0),
                    DIM,
                );
            }
        } else if no_visible_items && canvas_rect.height() >= 76.0 {
            let msg = match self.filter {
                RoomFilter::Active => "No active instruments right now",
                RoomFilter::Armed => "No armed tracks in session",
                _ => "No instruments visible",
            };
            painter.text(
                canvas_rect.center(),
                Align2::CENTER_CENTER,
                msg,
                FontId::proportional(12.0),
                DIM,
            );
        }
    }

    pub(super) fn paint_filter_hud(&mut self, ui: &mut egui::Ui, canvas_rect: Rect) {
        let hud_w = (canvas_rect.width() - 140.0).max(80.0);
        let hud_rect = Rect::from_min_size(
            Pos2::new(canvas_rect.left() + 8.0, canvas_rect.top() + 4.0),
            Vec2::new(hud_w, 22.0),
        );
        let mut hud_ui = ui.child_ui(hud_rect, egui::Layout::left_to_right(egui::Align::Center));
        hud_ui.spacing_mut().item_spacing.x = 4.0;
        for f in RoomFilter::ALL {
            let active = self.filter == f && self.focused_cluster.is_none();
            let btn = egui::Button::new(
                RichText::new(f.label())
                    .size(10.0)
                    .color(if active { GROUND } else { DIM }),
            )
            .fill(if active { TEAL } else { PANEL })
            .stroke(Stroke::new(1.0_f32, if active { TEAL } else { LINE }))
            .rounding(Rounding::same(3.0))
            .min_size(Vec2::new(0.0, 18.0));
            if hud_ui.add(btn).clicked() {
                let had_focus = self.focused_cluster.take().is_some();
                self.filter = f;
                self.filter_user_set = true;
                if had_focus {
                    self.cam.reset();
                }
            }
        }
        if let Some(key) = self.focused_cluster {
            let back = egui::Button::new(
                RichText::new(format!("← {}", key.label()))
                    .size(10.0)
                    .color(TEAL),
            )
            .fill(PANEL)
            .stroke(Stroke::new(1.0_f32, TEAL))
            .rounding(Rounding::same(3.0))
            .min_size(Vec2::new(0.0, 18.0));
            if hud_ui.add(back).clicked() {
                self.focused_cluster = None;
                self.cam.reset();
            }
        }
    }

    pub(super) fn paint_bottom_bar(
        &mut self,
        ui: &mut egui::Ui,
        bar_rect: Rect,
        s: &Snapshot,
        st: &Shared,
        keys: &Keymap,
        has_return: bool,
    ) -> (Option<Command>, Option<String>) {
        let mut fired = None;
        let mut failed = None;
        let painter = ui.painter().with_clip_rect(bar_rect);
        painter.rect_filled(
            bar_rect,
            0.0,
            Color32::from_rgba_unmultiplied(PANEL.r(), PANEL.g(), PANEL.b(), 215),
        );
        painter.line_segment([bar_rect.left_top(), bar_rect.right_top()], Stroke::new(1.0_f32, LINE));

        let mut bar_ui = ui.child_ui(
            bar_rect.shrink2(Vec2::new(10.0, 4.0)),
            egui::Layout::left_to_right(egui::Align::Center),
        );
        bar_ui.spacing_mut().item_spacing.x = 6.0;

        let add_btn = bar_ui.add(
            egui::Button::new(RichText::new("+ Add Instrument").color(GROUND).strong())
                .fill(TEAL)
                .min_size(Vec2::new(124.0, 24.0)),
        );
        if add_btn.clicked() {
            self.installed_cache = Some(studio::installed(st));
            self.add_menu_open = !self.add_menu_open;
        }
        if self.add_menu_open {
            let popup_id = ui.id().with("add-instrument-menu");
            let area_resp = egui::Area::new(popup_id)
                .order(egui::Order::Foreground)
                .pivot(Align2::LEFT_BOTTOM)
                .fixed_pos(add_btn.rect.left_top() - Vec2::new(0.0, 6.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0_f32, LINE))
                        .show(ui, |ui| {
                            ui.set_min_width(240.0);
                            ui.label(RichText::new("Add Instrument to Room").small().color(DIM));
                            ui.separator();
                            let list =
                                self.installed_cache.get_or_insert_with(|| studio::installed(st));
                            let mut instruments: Vec<&Installed> = list
                                .iter()
                                .filter(|p| {
                                    p.instrument
                                        || crate::plugin_blurbs::blurb(&p.name)
                                            .is_some_and(|(cat, _)| cat == "Instrument")
                                })
                                .collect();
                            if instruments.is_empty() {
                                ui.label(
                                    RichText::new("No instrument plugins scanned yet").color(DIM),
                                );
                            } else {
                                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                    for p in instruments.drain(..) {
                                        let tag =
                                            if p.bitdepth { "Bitdepth" } else { p.format.as_str() };
                                        let row_text = format!("{}  ({})", p.name, tag);
                                        if ui
                                            .button(
                                                RichText::new(row_text)
                                                    .color(if p.bitdepth { TEAL } else { FG }),
                                            )
                                            .clicked()
                                        {
                                            let tid = studio::new_track(st, Kind::Midi);
                                            let _ = studio::rename(st, tid, &p.name);
                                            studio::select(st, tid);
                                            if let Err(e) = studio::add_insert(st, tid, &p.id) {
                                                failed = Some(e);
                                            }
                                            self.add_menu_open = false;
                                        }
                                    }
                                });
                            }
                        });
                });
            let click_outside = ui.input(|i| {
                i.pointer.any_click()
                    && i.pointer.latest_pos().is_some_and(|p| {
                        !area_resp.response.rect.contains(p) && !add_btn.rect.contains(p)
                    })
            });
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) || click_outside {
                self.add_menu_open = false;
            }
        }

        for (cmd, label, col) in [
            (Command::NewAudioTrack, "+ Audio", FG),
            (Command::NewMidiTrack, "+ MIDI", VIOLET),
            (Command::NewReturnTrack, "+ Return", AMBER),
        ] {
            if bar_ui
                .add(
                    egui::Button::new(RichText::new(label).color(col))
                        .fill(RAISE)
                        .min_size(Vec2::new(0.0, 24.0)),
                )
                .on_hover_text(format!("{} ({})", cmd.title(), keys.label(cmd)))
                .clicked()
            {
                fired = Some(cmd);
            }
        }
        if has_return && bar_rect.width() >= 760.0 {
            let btn = egui::Button::new(
                RichText::new("Room FX").color(if self.spatial_send { ROSE } else { DIM }),
            )
            .fill(if self.spatial_send { RAISE } else { PANEL })
            .min_size(Vec2::new(0.0, 24.0));
            if bar_ui
                .add(btn)
                .on_hover_text("Auto-adjust first Return send when dragging front/back (Z)")
                .clicked()
            {
                self.spatial_send = !self.spatial_send;
            }
        }

        let mut right_ui = ui.child_ui(
            bar_rect.shrink2(Vec2::new(10.0, 4.0)),
            egui::Layout::right_to_left(egui::Align::Center),
        );
        right_ui.spacing_mut().item_spacing.x = 8.0;
        if right_ui
            .add(
                egui::Button::new(RichText::new("Reset view").color(DIM))
                    .fill(HOVER)
                    .min_size(Vec2::new(0.0, 24.0)),
            )
            .on_hover_text("Reset 3D camera (or double-click empty floor)")
            .clicked()
        {
            self.focused_cluster = None;
            self.cam.reset();
        }
        let status = if s.tracks.is_empty() {
            "Empty room".to_string()
        } else if s.tracks.len() == 1 {
            "1 object in room".to_string()
        } else {
            format!("{} objects in room", s.tracks.len())
        };
        right_ui.label(RichText::new(status).small().color(DIM));
        if bar_rect.width() >= 960.0 {
            if let Some(part) = self.hovered_desk {
                let msg = match part {
                    DeskPart::Screen => "· Mix Desk Screen · Double-click → Timeline",
                    DeskPart::Faders => "· Mix Desk Faders · Double-click → Mixer",
                };
                right_ui.label(RichText::new(msg).small().color(TEAL));
            } else if let Some(id) = self.hovered_track {
                if let Some(h) = self.hits.iter().find(|h| h.track_id == id) {
                    let msg = if h.cluster_key.is_some() {
                        "· Double-click bay to enter".to_string()
                    } else {
                        format!("· {} · Drag X/Z · Opt+Click", h.archetype.label())
                    };
                    right_ui.label(RichText::new(msg).small().color(TEAL));
                }
            } else if !s.tracks.is_empty() {
                right_ui.label(
                    RichText::new("· Drag X/Z to mix · Opt+Click to audition")
                        .small()
                        .color(DIM),
                );
            }
        } else if bar_rect.width() >= 900.0 {
            if let Some(id) = self.hovered_track {
                if let Some(h) = self.hits.iter().find(|h| h.track_id == id) {
                    right_ui.label(
                        RichText::new(format!("· {}", h.archetype.label()))
                            .small()
                            .color(TEAL),
                    );
                }
            }
        }

        (fired, failed)
    }

    pub(super) fn paint_desk_pill(&self, painter: &egui::Painter, canvas_rect: Rect, anchor: Pos2) {
        let galley = painter.layout_no_wrap(
            "Mix Desk · Bloom Session & Mixer".to_string(),
            FontId::proportional(11.0),
            FG,
        );
        let pad = Vec2::new(8.0, 3.0);
        let size = galley.size() + pad * 2.0;
        let bounds = canvas_rect.shrink(6.0);
        if size.x > bounds.width() || size.y > bounds.height() {
            return;
        }
        let half = size * 0.5;
        let cx = anchor.x.clamp(bounds.left() + half.x, bounds.right() - half.x);
        let cy = (anchor.y - 12.0).clamp(bounds.top() + half.y, bounds.bottom() - half.y);
        let rect = Rect::from_center_size(Pos2::new(cx, cy), size);
        painter.rect(
            rect,
            Rounding::same(4.0),
            Color32::from_rgba_unmultiplied(16, 36, 46, 225),
            Stroke::new(1.0_f32, TEAL),
        );
        painter.galley(rect.min + pad, galley, FG);
    }

    pub(super) fn paint_drag_readout(
        &self,
        painter: &egui::Painter,
        canvas_rect: Rect,
        anchor: Pos2,
        track: &Track,
        first_return: Option<(u32, &str)>,
    ) {
        let pan_pct = (track.pan * 50.0).round() as i32;
        let pan_str = if pan_pct == 0 {
            "C".to_string()
        } else if pan_pct < 0 {
            format!("L {}", -pan_pct)
        } else {
            format!("R {pan_pct}")
        };
        let vol_str = if track.volume_db <= -69.5 {
            "-inf dB".to_string()
        } else {
            format!("{:+.1} dB", track.volume_db)
        };
        let text = match first_return.filter(|&(rid, _)| self.spatial_send && !track.is_return() && rid != track.id) {
            Some((rid, rname)) => {
                let sdb = track.send_db(rid);
                let s_str = if sdb <= -69.0 {
                    "Dry".to_string()
                } else {
                    format!("{rname} {sdb:.0} dB")
                };
                format!("{pan_str} · {vol_str} · {s_str}")
            }
            None => format!("{pan_str} · {vol_str}"),
        };
        let font = FontId::proportional(11.0);
        let galley = painter.layout_no_wrap(text, font, TEAL);
        let pad = Vec2::new(8.0, 4.0);
        let size = galley.size() + pad * 2.0;
        let bounds = canvas_rect.shrink(6.0);
        if size.x > bounds.width() || size.y > bounds.height() {
            return;
        }
        let half = size * 0.5;
        let target = anchor - Vec2::new(0.0, 28.0);
        let cx = target.x.clamp(bounds.left() + half.x, bounds.right() - half.x);
        let cy = target.y.clamp(bounds.top() + half.y, bounds.bottom() - half.y);
        let rect = Rect::from_center_size(Pos2::new(cx, cy), size);
        painter.rect(
            rect,
            Rounding::same(4.0),
            Color32::from_rgba_unmultiplied(12, 24, 32, 238),
            Stroke::new(1.0_f32, TEAL),
        );
        painter.galley(rect.min + pad, galley, TEAL);
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max {
        s.to_string()
    } else if max == 1 {
        "…".to_string()
    } else {
        let mut out: String = s.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}
