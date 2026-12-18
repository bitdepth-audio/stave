//! The 3D Studio Room view: an empty architectural live room by default that
//! populates with 3D instrument rigs as tracks and plugins are added.

pub mod instruments;
pub mod math;
pub mod render;
pub mod stage;

use std::collections::{HashMap, HashSet};

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};

use crate::keys::{Command, Keymap};
use crate::session::{Kind, Track};
use crate::studio::{self, Installed, Shared, Snapshot};
use crate::theme::{AMBER, DIM, FG, GROUND, HOVER, LINE, PANEL, RAISE, RED, TEAL, VIOLET, track_color};
use instruments::{Archetype, draw_instrument, primary_device_name};
use math::{Camera, clamp_floor, pan_to_x, spread_floor_slot, volume_to_z, x_to_pan};
use render::Scene3D;

#[derive(Clone, Copy, Debug)]
struct RoomHit {
    track_id: u32,
    rect: Rect,
    anchor_top: Option<Pos2>,
    depth: f32,
    archetype: Archetype,
}

#[derive(Clone, Copy, Debug)]
pub struct RoomDrop {
    pub track: Option<(u32, Rect)>,
    pub pan: Option<f32>,
}

#[derive(Default)]
pub struct RoomView {
    pub cam: Camera,
    scene: Scene3D,
    area: Option<Rect>,
    hits: Vec<RoomHit>,
    /// User-dragged floor positions (x, z) by track id.
    custom_pos: HashMap<u32, (f32, f32)>,
    /// Spawn-in animation progress 0..1 per track id.
    spawn: HashMap<u32, f32>,
    /// Smoothed visual meter level 0..1 per track id.
    meters_smooth: HashMap<u32, f32>,
    seen_tracks: HashSet<u32>,
    initialized: bool,
    hovered_track: Option<u32>,
    dragging_track: Option<u32>,
    context_track: Option<u32>,
    installed_cache: Option<Vec<Installed>>,
    add_menu_open: bool,
    pub open_effects: bool,
    pub open_devices: bool,
}

impl RoomView {
    pub fn area(&self) -> Option<Rect> {
        self.area
    }

    pub fn is_animating(&self) -> bool {
        self.cam.reset_goal.is_some() || self.spawn.values().any(|&v| v < 0.999)
    }

    pub fn drop_at(&self, pos: Pos2) -> Option<RoomDrop> {
        let area = self.area?;
        if !area.contains(pos) {
            return None;
        }
        // `hits` is sorted front-to-back (smallest depth first).
        if let Some(h) = self.hits.iter().find(|h| h.rect.contains(pos)) {
            return Some(RoomDrop {
                track: Some((h.track_id, h.rect)),
                pan: None,
            });
        }
        let pan = self
            .cam
            .ray_to_floor(pos, area, 0.0)
            .map(|p| x_to_pan(p.x.clamp(-math::FLOOR_X_LIMIT, math::FLOOR_X_LIMIT)));
        Some(RoomDrop { track: None, pan })
    }

    fn resolve_positions(&mut self, tracks: &[Track]) -> Vec<(u32, (f32, f32))> {
        let alive: HashSet<u32> = tracks.iter().map(|t| t.id).collect();
        self.custom_pos.retain(|id, _| alive.contains(id));

        let mut occupied: Vec<(f32, f32)> = tracks
            .iter()
            .filter_map(|t| self.custom_pos.get(&t.id).copied())
            .collect();

        let mut out = Vec::with_capacity(tracks.len());
        for (idx, t) in tracks.iter().enumerate() {
            let pos = if let Some(&p) = self.custom_pos.get(&t.id) {
                p
            } else {
                let pref_x = pan_to_x(t.pan);
                let pref_z = volume_to_z(t.volume_db);
                let p = spread_floor_slot(pref_x, pref_z, &occupied, idx);
                occupied.push(p);
                p
            };
            out.push((t.id, pos));
        }
        out
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        st: &Shared,
        meters: &[(u32, f32)],
        keys: &Keymap,
    ) -> (Option<Command>, Option<String>) {
        let full = ui.max_rect();
        self.area = Some(full);
        let dt = ui.input(|i| i.unstable_dt).clamp(0.001, 0.1);
        let time_sec = ui.input(|i| i.time);

        // Track spawn animations: existing tracks at startup appear immediately; newly added tracks pop in.
        let alive: HashSet<u32> = s.tracks.iter().map(|t| t.id).collect();
        if !self.initialized {
            for &id in &alive {
                self.seen_tracks.insert(id);
                self.spawn.insert(id, 1.0);
            }
            self.initialized = true;
        } else {
            self.seen_tracks.retain(|id| alive.contains(id));
            self.spawn.retain(|id, _| alive.contains(id));
            for &id in &alive {
                if self.seen_tracks.insert(id) {
                    self.spawn.insert(id, 0.05);
                }
            }
        }
        for v in self.spawn.values_mut() {
            if *v < 1.0 {
                *v = (*v + dt * 3.4).min(1.0);
            }
        }
        self.cam.tick(dt);

        // Smooth per-track meter values.
        let meter_map: HashMap<u32, f32> = meters.iter().copied().collect();
        self.meters_smooth.retain(|id, _| alive.contains(id));
        for &id in &alive {
            let raw = meter_map.get(&id).copied().unwrap_or(0.0).clamp(0.0, 1.0);
            let cur = self.meters_smooth.entry(id).or_insert(0.0);
            *cur = if raw > *cur {
                raw
            } else {
                (*cur - dt * 2.2).max(raw)
            };
        }

        // Reserve interactive 3D canvas above the minimal floating bottom bar.
        let bar_h = 36.0;
        let canvas_rect = Rect::from_min_max(full.min, Pos2::new(full.right(), (full.bottom() - bar_h).max(full.top() + 40.0)));
        let bar_rect = Rect::from_min_max(Pos2::new(full.left(), canvas_rect.bottom()), full.max);

        let resp = ui.interact(canvas_rect, ui.id().with("room-canvas"), Sense::click_and_drag());

        // Hover picking against last frame's projected hitboxes.
        let pointer = ui.input(|i| i.pointer.latest_pos());
        self.hovered_track = if self.dragging_track.is_some() {
            self.dragging_track
        } else if resp.hovered() {
            pointer.and_then(|p| self.hits.iter().find(|h| h.rect.contains(p)).map(|h| h.track_id))
        } else {
            None
        };

        // Mouse interactions on the 3D canvas.
        if resp.hovered() {
            let scroll_y = ui.input(|i| i.raw_scroll_delta.y + i.zoom_delta().ln() * 140.0);
            if scroll_y.abs() > 0.01 {
                self.cam.reset_goal = None;
                self.cam.distance = (self.cam.distance - scroll_y * 0.012).clamp(5.2, 16.5);
            }
        }
        if resp.clicked() {
            if let Some(id) = self.hovered_track {
                studio::select(st, id);
            }
        }
        if resp.double_clicked() {
            if let Some(id) = self.hovered_track {
                studio::select(st, id);
                if s.tracks.iter().any(|t| t.id == id && !t.inserts.is_empty()) {
                    self.open_devices = true;
                } else {
                    self.open_effects = true;
                }
            } else {
                self.cam.reset();
            }
        }
        if resp.secondary_clicked() {
            self.context_track = self.hovered_track;
            if let Some(id) = self.context_track {
                studio::select(st, id);
            }
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            self.dragging_track = self.hovered_track;
            if let Some(id) = self.dragging_track {
                studio::select(st, id);
            }
        }
        if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(id) = self.dragging_track {
                if let Some(p) = pointer.and_then(|pt| self.cam.ray_to_floor(pt, full, 0.0)) {
                    let (nx, nz) = clamp_floor(p.x, p.z);
                    self.custom_pos.insert(id, (nx, nz));
                    let pan = x_to_pan(nx);
                    let _ = studio::edit_track(st, id, |t| t.pan = pan);
                }
            } else {
                let d = resp.drag_delta();
                if d != Vec2::ZERO {
                    self.cam.reset_goal = None;
                    self.cam.yaw = (self.cam.yaw - d.x * 0.0065).clamp(-1.15, 1.15);
                    self.cam.pitch = (self.cam.pitch + d.y * 0.0055).clamp(0.14, 1.12);
                }
            }
        }
        if resp.drag_stopped() {
            self.dragging_track = None;
        }

        // Right-click context menu for an instrument in the room.
        resp.context_menu(|ui| {
            let Some(id) = self.context_track else {
                if ui.button("Reset camera view").clicked() {
                    self.cam.reset();
                    ui.close_menu();
                }
                return;
            };
            let Some(track) = s.tracks.iter().find(|t| t.id == id) else {
                ui.close_menu();
                return;
            };
            ui.label(RichText::new(&track.name).strong().color(FG));
            ui.separator();
            if ui.button("Open Devices").clicked() {
                studio::select(st, id);
                self.open_devices = true;
                ui.close_menu();
            }
            if ui.button("Open Effects").clicked() {
                studio::select(st, id);
                self.open_effects = true;
                ui.close_menu();
            }
            if ui.button(if track.mute { "Unmute" } else { "Mute" }).clicked() {
                let _ = studio::toggle_mute(st, id);
                ui.close_menu();
            }
            if ui.button(if track.solo { "Unsolo" } else { "Solo" }).clicked() {
                let _ = studio::edit_track(st, id, |t| t.solo = !t.solo);
                ui.close_menu();
            }
            if track.kind != Kind::Return && ui.button(if track.arm { "Disarm" } else { "Arm" }).clicked() {
                let _ = studio::toggle_arm(st, id);
                ui.close_menu();
            }
            if !s.rec_tracks.contains(&id) {
                ui.separator();
                if ui.button(RichText::new("Delete track").color(RED)).clicked() {
                    studio::delete(st, id);
                    ui.close_menu();
                }
            }
        });

        // Build & paint the 3D studio room + all instruments.
        let positions = self.resolve_positions(&s.tracks);
        self.scene.clear();
        stage::build_room(&mut self.scene, s.tracks.is_empty(), time_sec);

        let mut next_hits = Vec::with_capacity(s.tracks.len());
        for (track, &(_, (x, z))) in s.tracks.iter().zip(positions.iter()) {
            let sp = self.spawn.get(&track.id).copied().unwrap_or(1.0);
            // Smooth ease-out-back pop-in curve
            let scale = if sp >= 1.0 {
                1.0
            } else {
                let inv = 1.0 - sp;
                1.0 - inv * inv * inv + 0.08 * (sp * std::f32::consts::PI).sin()
            };
            let meter = self.meters_smooth.get(&track.id).copied().unwrap_or(0.0);
            let selected = s.selected == Some(track.id);
            let hovered = self.hovered_track == Some(track.id);
            let vis = draw_instrument(
                &mut self.scene,
                &self.cam,
                full,
                track,
                x,
                z,
                scale,
                meter,
                selected,
                hovered,
                time_sec,
            );
            if let Some(hr) = vis.hit_rect {
                next_hits.push(RoomHit {
                    track_id: track.id,
                    rect: hr,
                    anchor_top: vis.anchor_top,
                    depth: vis.depth,
                    archetype: vis.archetype,
                });
            }
        }
        next_hits.sort_by(|a, b| a.depth.total_cmp(&b.depth));

        let painter = ui.painter().with_clip_rect(full);
        painter.rect_filled(full, 0.0, GROUND);
        self.scene.paint(&painter, &self.cam, full);

        // Paint crisp floating labels over instruments (selected/hovered prioritized; zero text overlap).
        let show_all_labels = s.tracks.len() <= 24;
        let safe_bounds = canvas_rect.shrink(4.0);
        let mut label_order: Vec<usize> = (0..next_hits.len()).collect();
        label_order.sort_by_key(|&idx| {
            let tid = next_hits[idx].track_id;
            let prio = if s.selected == Some(tid) {
                0
            } else if self.hovered_track == Some(tid) {
                1
            } else {
                2
            };
            (prio, idx)
        });
        let mut placed_labels: Vec<Rect> = Vec::new();
        for idx in label_order {
            let h = &next_hits[idx];
            let Some(pos) = h.anchor_top else { continue };
            if !safe_bounds.contains(pos) {
                continue;
            }
            let Some(track) = s.tracks.iter().find(|t| t.id == h.track_id) else {
                continue;
            };
            let selected = s.selected == Some(track.id);
            let hovered = self.hovered_track == Some(track.id);
            let active = self.meters_smooth.get(&track.id).copied().unwrap_or(0.0) > 0.08;
            if !show_all_labels && !selected && !hovered && !active {
                continue;
            }
            let dev = primary_device_name(track).filter(|d| !d.eq_ignore_ascii_case(&track.name));
            let raw_label = match dev {
                Some(d) => format!("{} · {}", track.name, d),
                None => track.name.clone(),
            };
            let label = truncate_chars(&raw_label, if selected || hovered { 32 } else { 20 });
            let font = FontId::proportional(if selected || hovered { 11.5 } else { 10.0 });
            let galley = painter.layout_no_wrap(label, font, if selected || hovered { FG } else { DIM });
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
            let bg = if selected {
                Color32::from_rgba_unmultiplied(16, 36, 46, 225)
            } else {
                Color32::from_rgba_unmultiplied(12, 16, 25, if hovered { 225 } else { 175 })
            };
            let border = if selected {
                TEAL
            } else if hovered {
                track_color(track)
            } else {
                LINE
            };
            painter.rect(pill, Rounding::same(4.0), bg, Stroke::new(1.0, border));
            painter.galley(pill.min + pad, galley, FG);
        }

        // Empty-room welcoming prompt (when zero tracks exist in the session).
        if s.tracks.is_empty() {
            let center_hint = Pos2::new(full.center().x, full.bottom() - 84.0);
            painter.text(
                center_hint,
                Align2::CENTER_CENTER,
                "Empty 3D Studio Room",
                FontId::proportional(14.0),
                FG,
            );
            painter.text(
                center_hint + Vec2::new(0.0, 18.0),
                Align2::CENTER_CENTER,
                "Add an instrument below or drag any plugin from the Browser into the room",
                FontId::proportional(11.0),
                DIM,
            );
        }

        self.hits = next_hits;

        // Bottom floating studio bar: + Add Instrument, + Audio / MIDI / Return, Reset view.
        let mut fired = None;
        let mut failed = None;
        painter.rect_filled(
            bar_rect,
            0.0,
            Color32::from_rgba_unmultiplied(PANEL.r(), PANEL.g(), PANEL.b(), 215),
        );
        painter.line_segment(
            [Pos2::new(bar_rect.left(), bar_rect.top()), Pos2::new(bar_rect.right(), bar_rect.top())],
            Stroke::new(1.0, LINE),
        );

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
                        .stroke(Stroke::new(1.0, LINE))
                        .show(ui, |ui| {
                            ui.set_min_width(240.0);
                            ui.label(RichText::new("Add Instrument to Room").small().color(DIM));
                            ui.separator();
                            let list = self.installed_cache.get_or_insert_with(|| studio::installed(st));
                            let mut instruments: Vec<&Installed> = list
                                .iter()
                                .filter(|p| {
                                    p.instrument
                                        || crate::plugin_blurbs::blurb(&p.name)
                                            .is_some_and(|(cat, _)| cat == "Instrument")
                                })
                                .collect();
                            if instruments.is_empty() {
                                ui.label(RichText::new("No instrument plugins scanned yet").color(DIM));
                            } else {
                                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                    for p in instruments.drain(..) {
                                        let tag = if p.bitdepth { "Bitdepth" } else { p.format.as_str() };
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
            if ui.input(|i| i.key_pressed(egui::Key::Escape))
                || (ui.input(|i| i.pointer.any_click())
                    && !area_resp.response.hovered()
                    && !add_btn.hovered())
            {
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
        if let Some(id) = self.hovered_track {
            if let Some(h) = self.hits.iter().find(|h| h.track_id == id) {
                right_ui.label(RichText::new(format!("· {}", h.archetype.label())).small().color(TEAL));
            }
        }

        (fired, failed)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Track;
    use crate::studio::{snapshot, test_shared};

    #[test]
    fn empty_session_renders_empty_room_and_adding_tracks_populates_hits() {
        let st = test_shared(Vec::new());
        let ctx = egui::Context::default();
        let keys = Keymap::defaults();
        let mut room = RoomView::default();

        // Empty session: 0 hits.
        let s0 = snapshot(&st);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    room.show(ui, &s0, &st, &[], &keys);
                });
            },
        );
        assert!(room.hits.is_empty(), "empty session must render an empty 3D room");

        // Add two tracks/instruments and verify they appear with distinct hitboxes.
        let mut t1 = Track::new(1, Kind::Midi, "Chime".into());
        t1.inserts.push(crate::session::Insert {
            uid: 10,
            plugin: "chime".into(),
            stereo_outputs: 1,
            name: "Bitdepth Chime".into(),
            vendor: "Bitdepth Audio".into(),
            bypass: false,
            state: Default::default(),
            values: Default::default(),
            mpe_bend: crate::session::MPE_BEND,
        });
        let t2 = Track::new(2, Kind::Audio, "Lead Vox".into());
        let st2 = test_shared(vec![t1, t2]);
        let s1 = snapshot(&st2);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    room.show(ui, &s1, &st2, &[(1, 0.4), (2, 0.2)], &keys);
                });
            },
        );
        assert_eq!(room.hits.len(), 2);
        assert_ne!(room.hits[0].rect.center(), room.hits[1].rect.center());
        // Drop onto an existing instrument targets that track.
        let drop_on_first = room.drop_at(room.hits[0].rect.center()).unwrap();
        assert_eq!(drop_on_first.track.map(|(id, _)| id), Some(1));
    }
}
