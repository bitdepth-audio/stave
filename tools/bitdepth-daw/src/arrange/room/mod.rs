//! The 3D Studio Room view: an empty architectural live room by default that
//! populates with reactive 3D instrument rigs, persisted 2D spatial mixing,
//! floor send cables, transient ripples, Option+Click auditioning, and
//! smart cluster bays for large sessions.

pub mod activity;
pub mod clusters;
mod hud;
pub mod instruments;
pub mod math;
pub mod render;
pub mod stage;

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Vec2};

use activity::{AuditionState, RippleState, active_notes_by_track};
use clusters::{ClusterKey, RoomFilter, build_clusters, cluster_of};
use hud::LabelMeta;
use crate::keys::{Command, Keymap};
use crate::session::{Kind, Track};
use crate::studio::{self, Installed, Shared, Snapshot};
use crate::theme::{FG, GROUND, RED, ROSE, track_color};
use instruments::{Archetype, draw_instrument, primary_device_name};
use math::{Camera, Vec3, clamp_floor, pan_to_x, spread_floor_slot, volume_to_z, x_to_pan, z_to_send_db, z_to_volume};
use render::Scene3D;

#[derive(Clone, Copy, Debug)]
struct SyncedPos {
    pos: (f32, f32),
    room_pos_seen: Option<[f32; 2]>,
    pan: f32,
    volume_db: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RoomHit {
    pub(super) track_id: u32,
    pub(super) cluster_key: Option<ClusterKey>,
    pub(super) world_pos: (f32, f32),
    pub(super) rect: Rect,
    pub(super) anchor_top: Option<Pos2>,
    pub(super) depth: f32,
    pub(super) archetype: Archetype,
}

#[derive(Clone, Copy, Debug)]
pub struct RoomDrop {
    pub track: Option<(u32, Rect)>,
    pub pan: Option<f32>,
}

struct DrawItem<'a> {
    id: u32,
    cluster_key: Option<ClusterKey>,
    pos: (f32, f32),
    scale: f32,
    meter: f32,
    notes: &'a [u8],
    stack_count: usize,
    selected: bool,
    solo: bool,
    arm: bool,
    mute: bool,
    label: String,
    track: &'a Track,
}

pub struct RoomView {
    pub cam: Camera,
    scene: Scene3D,
    area: Option<Rect>,
    hits: Vec<RoomHit>,
    /// Per-track resolved position state synced with `TrackData::room_pos` and external Mixer/Undo edits.
    synced: HashMap<u32, SyncedPos>,
    /// Cached resolved floor slots for every track in snapshot order.
    pos_cache: Vec<(u32, (f32, f32))>,
    pos_sig: u64,
    pos_dirty: bool,
    /// Last opened project folder so switching projects resets room state cleanly.
    last_folder: Option<String>,
    filter: RoomFilter,
    filter_user_set: bool,
    focused_cluster: Option<ClusterKey>,
    spatial_send: bool,
    ripples: RippleState,
    audition: AuditionState,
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

impl Default for RoomView {
    fn default() -> Self {
        Self {
            cam: Camera::default(),
            scene: Scene3D::default(),
            area: None,
            hits: Vec::new(),
            synced: HashMap::new(),
            pos_cache: Vec::new(),
            pos_sig: 0,
            pos_dirty: false,
            last_folder: None,
            filter: RoomFilter::All,
            filter_user_set: false,
            focused_cluster: None,
            spatial_send: true,
            ripples: RippleState::default(),
            audition: AuditionState::default(),
            spawn: HashMap::new(),
            meters_smooth: HashMap::new(),
            seen_tracks: HashSet::new(),
            initialized: false,
            hovered_track: None,
            dragging_track: None,
            context_track: None,
            installed_cache: None,
            add_menu_open: false,
            open_effects: false,
            open_devices: false,
        }
    }
}

impl RoomView {
    pub fn area(&self) -> Option<Rect> {
        self.area
    }

    pub fn is_animating(&self) -> bool {
        self.cam.reset_goal.is_some()
            || self.spawn.values().any(|&v| v < 0.999)
            || self.ripples.has_active()
            || self.audition.has_active()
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

    /// Move an instrument on the 3D floor and update pan, volume, optional return send,
    /// and persisted `room_pos` in one coalesced undo gesture (off the audio thread).
    pub(crate) fn set_track_floor_pos(
        &mut self,
        st: &Shared,
        id: u32,
        first_return: Option<u32>,
        x: f32,
        z: f32,
    ) {
        let (nx, nz) = clamp_floor(x, z);
        let pan = x_to_pan(nx);
        let volume_db = z_to_volume(nz);
        let send = if self.spatial_send {
            first_return
                .filter(|&r| r != id)
                .map(|r| (r, z_to_send_db(nz)))
        } else {
            None
        };
        let pos = [nx, nz];
        self.synced.insert(
            id,
            SyncedPos {
                pos: (nx, nz),
                room_pos_seen: Some(pos),
                pan,
                volume_db,
            },
        );
        self.pos_dirty = true;
        let _ = studio::set_room_placement(st, id, pos, pan, volume_db, send);
    }

    fn resolve_positions(&mut self, tracks: &[Track]) {
        let sig = tracks_signature(tracks);
        if !self.pos_dirty && sig == self.pos_sig && self.pos_cache.len() == tracks.len() {
            return;
        }

        let alive: HashSet<u32> = tracks.iter().map(|t| t.id).collect();
        self.synced.retain(|id, _| alive.contains(id));

        // Reconcile persisted `room_pos` with external Mixer/Undo changes.
        let mut fixed: HashMap<u32, (f32, f32)> = HashMap::new();
        for t in tracks {
            if let Some([rx, rz]) = t.room_pos {
                let resolved = match self.synced.get(&t.id) {
                    Some(prev) if prev.room_pos_seen == t.room_pos => {
                        let x = if (t.pan - prev.pan).abs() > 1e-3 {
                            pan_to_x(t.pan)
                        } else {
                            prev.pos.0
                        };
                        let z = if (t.volume_db - prev.volume_db).abs() > 1e-3 {
                            volume_to_z(t.volume_db)
                        } else {
                            prev.pos.1
                        };
                        (x, z)
                    }
                    _ => (rx, rz),
                };
                self.synced.insert(
                    t.id,
                    SyncedPos {
                        pos: resolved,
                        room_pos_seen: t.room_pos,
                        pan: t.pan,
                        volume_db: t.volume_db,
                    },
                );
                fixed.insert(t.id, resolved);
            } else {
                self.synced.remove(&t.id);
            }
        }

        let mut occupied: Vec<(f32, f32)> = tracks
            .iter()
            .filter_map(|t| fixed.get(&t.id).copied())
            .collect();

        self.pos_cache.clear();
        self.pos_cache.reserve(tracks.len());
        for (idx, t) in tracks.iter().enumerate() {
            let pos = if let Some(&p) = fixed.get(&t.id) {
                p
            } else {
                let pref_x = pan_to_x(t.pan);
                let pref_z = volume_to_z(t.volume_db);
                let p = spread_floor_slot(pref_x, pref_z, &occupied, idx);
                occupied.push(p);
                p
            };
            self.pos_cache.push((t.id, pos));
        }
        self.pos_sig = sig;
        self.pos_dirty = false;
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        st: &Shared,
        meters: &[(u32, f32)],
        keys: &Keymap,
    ) -> (Option<Command>, Option<String>) {
        if self.last_folder.as_deref() != Some(s.folder.as_str()) {
            self.synced.clear();
            self.seen_tracks.clear();
            self.spawn.clear();
            self.meters_smooth.clear();
            self.pos_cache.clear();
            self.ripples.clear();
            self.audition.release_all(st);
            self.dragging_track = None;
            self.context_track = None;
            self.hovered_track = None;
            self.add_menu_open = false;
            self.focused_cluster = None;
            self.filter_user_set = false;
            self.filter = if s.tracks.len() > 24 {
                RoomFilter::Groups
            } else {
                RoomFilter::All
            };
            self.initialized = false;
            self.pos_dirty = true;
            self.last_folder = Some(s.folder.clone());
        } else if !self.filter_user_set && s.tracks.len() > 24 && self.filter == RoomFilter::All {
            self.filter = RoomFilter::Groups;
        }

        let full = ui.max_rect();
        self.area = Some(full);
        let dt = ui.input(|i| i.unstable_dt).clamp(0.001, 0.1);
        let time_sec = ui.input(|i| i.time);
        self.audition.tick(st, time_sec);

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

        let notes_map = active_notes_by_track(s);
        let first_return = s.tracks.iter().find(|t| t.is_return()).map(|t| t.id);

        // Reserve interactive 3D canvas above the minimal floating bottom bar.
        let bar_h = 36.0;
        let canvas_rect = Rect::from_min_max(full.min, Pos2::new(full.right(), (full.bottom() - bar_h).max(full.top() + 40.0)));
        let bar_rect = Rect::from_min_max(Pos2::new(full.left(), canvas_rect.bottom()), full.max);

        let resp = ui.interact(canvas_rect, ui.id().with("room-canvas"), Sense::click_and_drag());

        // Hover picking against last frame's projected hitboxes.
        let pointer = ui.input(|i| i.pointer.latest_pos());
        let hovered_hit = if let Some(drag_id) = self.dragging_track {
            self.hits.iter().find(|h| h.track_id == drag_id).copied()
        } else if resp.hovered() {
            pointer.and_then(|p| self.hits.iter().find(|h| h.rect.contains(p)).copied())
        } else {
            None
        };
        self.hovered_track = hovered_hit.map(|h| h.track_id);

        // Mouse interactions on the 3D canvas.
        if resp.hovered() {
            let scroll_y = ui.input(|i| i.raw_scroll_delta.y + i.zoom_delta().max(0.01).ln() * 140.0);
            if scroll_y.abs() > 0.01 {
                self.cam.reset_goal = None;
                self.cam.distance = (self.cam.distance - scroll_y * 0.012).clamp(5.2, 16.5);
            }
        }
        if resp.clicked() {
            if let Some(h) = hovered_hit {
                studio::select(st, h.track_id);
                if ui.input(|i| i.modifiers.alt) {
                    self.audition.trigger(st, h.track_id, h.archetype, time_sec);
                }
            }
        }
        if resp.double_clicked() {
            if let Some(h) = hovered_hit {
                if let Some(key) = h.cluster_key {
                    self.focused_cluster = Some(key);
                    self.cam.focus_on(Vec3::new(h.world_pos.0, 0.85, h.world_pos.1), 7.4);
                } else {
                    studio::select(st, h.track_id);
                    self.cam.focus_on(Vec3::new(h.world_pos.0, 0.85, h.world_pos.1), 7.8);
                    if s.tracks.iter().any(|t| t.id == h.track_id && !t.inserts.is_empty()) {
                        self.open_devices = true;
                    } else {
                        self.open_effects = true;
                    }
                }
            } else {
                self.focused_cluster = None;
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
            self.dragging_track = hovered_hit.filter(|h| h.cluster_key.is_none()).map(|h| h.track_id);
            if let Some(id) = self.dragging_track {
                studio::select(st, id);
            }
        }
        if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(id) = self.dragging_track {
                if let Some(p) = pointer.and_then(|pt| self.cam.ray_to_floor(pt, full, 0.0)) {
                    self.set_track_floor_pos(st, id, first_return, p.x, p.z);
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
                    self.focused_cluster = None;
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

        // Build scene: stage + floor send cables + ripples + visible instruments or cluster bays.
        self.resolve_positions(&s.tracks);
        self.scene.clear();
        stage::build_room(&mut self.scene, s.tracks.is_empty(), time_sec);

        let grouped_overview = self.filter == RoomFilter::Groups && self.focused_cluster.is_none();
        let bays = if grouped_overview {
            build_clusters(&s.tracks, &self.meters_smooth, &notes_map, s.selected)
        } else {
            Vec::new()
        };

        let mut items: Vec<DrawItem<'_>> = Vec::new();
        if grouped_overview {
            for bay in &bays {
                let primary = &s.tracks[bay.primary_idx];
                items.push(DrawItem {
                    id: primary.id,
                    cluster_key: Some(bay.key),
                    pos: bay.pos,
                    scale: 1.0,
                    meter: bay.meter,
                    notes: &bay.notes,
                    stack_count: bay.track_indices.len(),
                    selected: bay.any_selected,
                    solo: bay.any_solo,
                    arm: bay.any_arm,
                    mute: bay.all_muted,
                    label: bay.label.clone(),
                    track: primary,
                });
            }
        } else {
            for (idx, track) in s.tracks.iter().enumerate() {
                if let Some(key) = self.focused_cluster {
                    if cluster_of(track, &s.tracks) != key {
                        continue;
                    }
                } else {
                    match self.filter {
                        RoomFilter::Active => {
                            let active = self.meters_smooth.get(&track.id).copied().unwrap_or(0.0) > 0.02
                                || notes_map.contains_key(&track.id)
                                || s.selected == Some(track.id);
                            if !active {
                                continue;
                            }
                        }
                        RoomFilter::Armed => {
                            if !track.arm && s.selected != Some(track.id) {
                                continue;
                            }
                        }
                        RoomFilter::All | RoomFilter::Groups => {}
                    }
                }
                let (_, pos) = self.pos_cache[idx];
                let sp = self.spawn.get(&track.id).copied().unwrap_or(1.0);
                let scale = if sp >= 1.0 {
                    1.0
                } else {
                    let inv = 1.0 - sp;
                    1.0 - inv * inv * inv + 0.08 * (sp * std::f32::consts::PI).sin()
                };
                let meter = self.meters_smooth.get(&track.id).copied().unwrap_or(0.0);
                let notes = notes_map.get(&track.id).map_or(&[][..], Vec::as_slice);
                let dev = primary_device_name(track).filter(|d| !d.eq_ignore_ascii_case(&track.name));
                let label = match dev {
                    Some(d) => format!("{} · {}", track.name, d),
                    None => track.name.clone(),
                };
                items.push(DrawItem {
                    id: track.id,
                    cluster_key: None,
                    pos,
                    scale,
                    meter,
                    notes,
                    stack_count: 1,
                    selected: s.selected == Some(track.id),
                    solo: track.solo,
                    arm: track.arm,
                    mute: track.mute,
                    label,
                    track,
                });
            }
        }

        // Floor send cables & transient ripples live on the Floor layer beneath all instrument bodies.
        self.draw_send_cables(s, &items, grouped_overview, &bays);
        let ripple_inputs: Vec<(u32, f32, f32, f32, usize, Color32)> = items
            .iter()
            .filter(|it| !it.mute)
            .map(|it| (it.id, it.pos.0, it.pos.1, it.meter, it.notes.len(), track_color(it.track)))
            .collect();
        self.ripples.update_and_draw(&mut self.scene, dt, &ripple_inputs);

        let basis = self.cam.basis(full);
        let mut next_hits = Vec::with_capacity(items.len());
        let mut hit_labels: Vec<LabelMeta> = Vec::with_capacity(items.len());
        for it in &items {
            let hovered = self.hovered_track == Some(it.id);
            let mut render_track = it.track.clone();
            render_track.mute = it.mute;
            render_track.solo = it.solo;
            render_track.arm = it.arm;
            let vis = draw_instrument(
                &mut self.scene,
                &basis,
                &render_track,
                it.pos.0,
                it.pos.1,
                it.scale,
                it.meter,
                it.notes,
                it.stack_count,
                it.selected,
                hovered,
                time_sec,
            );
            if let Some(hr) = vis.hit_rect {
                next_hits.push(RoomHit {
                    track_id: it.id,
                    cluster_key: it.cluster_key,
                    world_pos: it.pos,
                    rect: hr,
                    anchor_top: vis.anchor_top,
                    depth: vis.depth,
                    archetype: vis.archetype,
                });
                hit_labels.push(LabelMeta {
                    selected: it.selected,
                    hovered,
                    active: it.meter > 0.08 || !it.notes.is_empty(),
                    label: it.label.clone(),
                    color: track_color(it.track),
                });
            }
        }
        let mut hit_order: Vec<usize> = (0..next_hits.len()).collect();
        hit_order.sort_by(|&a, &b| next_hits[a].depth.total_cmp(&next_hits[b].depth));
        let sorted_hits: Vec<RoomHit> = hit_order.iter().map(|&i| next_hits[i]).collect();
        let sorted_labels: Vec<LabelMeta> = hit_order
            .into_iter()
            .map(|i| LabelMeta {
                selected: hit_labels[i].selected,
                hovered: hit_labels[i].hovered,
                active: hit_labels[i].active,
                label: std::mem::take(&mut hit_labels[i].label),
                color: hit_labels[i].color,
            })
            .collect();

        let painter = ui.painter().with_clip_rect(full);
        painter.rect_filled(full, 0.0, GROUND);
        self.scene.paint(&painter, &self.cam, full);

        if !s.tracks.is_empty() && canvas_rect.height() >= 68.0 {
            self.paint_filter_hud(ui, canvas_rect);
        }
        self.paint_floating_labels(&painter, canvas_rect, &sorted_hits, &sorted_labels);
        self.paint_empty_or_filter_hint(&painter, full, canvas_rect, s.tracks.is_empty(), items.is_empty());

        self.hits = sorted_hits;
        self.paint_bottom_bar(ui, bar_rect, s, st, keys, first_return.is_some())
    }

    fn draw_send_cables(
        &mut self,
        s: &Snapshot,
        items: &[DrawItem<'_>],
        grouped_overview: bool,
        bays: &[clusters::ClusterBay],
    ) {
        self.scene.begin_floor();
        if grouped_overview {
            let Some(ret_bay) = bays.iter().find(|b| b.key == ClusterKey::ReturnBus) else {
                return;
            };
            for (bi, bay) in bays.iter().enumerate() {
                if bay.key == ClusterKey::ReturnBus {
                    continue;
                }
                let max_send = bay
                    .track_indices
                    .iter()
                    .flat_map(|&idx| s.tracks[idx].sends.values().copied())
                    .fold(-70.0_f32, f32::max);
                if max_send <= -69.0 {
                    continue;
                }
                let strength = ((max_send + 48.0) / 48.0).clamp(0.12, 1.0);
                let live = bay.meter.max(0.2);
                let alpha = (42.0 + strength * 115.0 * live.min(1.0)) as u8;
                let c = Color32::from_rgba_unmultiplied(ROSE.r(), ROSE.g(), ROSE.b(), alpha);
                let bend = 0.45 * (((bi % 3) as f32) - 1.0);
                self.scene.add_floor_arc(
                    Vec3::new(bay.pos.0, 0.0, bay.pos.1),
                    Vec3::new(ret_bay.pos.0, 0.0, ret_bay.pos.1),
                    bend,
                    12,
                    1.2 + strength * 1.4,
                    c,
                );
            }
            return;
        }

        let ret_positions: HashMap<u32, (f32, f32)> = s
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.is_return())
            .filter_map(|(idx, t)| self.pos_cache.get(idx).map(|&(_, p)| (t.id, p)))
            .collect();
        if ret_positions.is_empty() {
            return;
        }
        for (ii, it) in items.iter().enumerate() {
            if it.track.is_return() {
                continue;
            }
            for (&ret_id, &send_db) in &it.track.sends {
                if send_db <= -69.0 {
                    continue;
                }
                let Some(&(rx, rz)) = ret_positions.get(&ret_id) else {
                    continue;
                };
                let strength = ((send_db + 48.0) / 48.0).clamp(0.10, 1.0);
                let live = it.meter.max(0.2);
                let alpha = (40.0 + strength * 120.0 * live.min(1.0)) as u8;
                let col = track_color(it.track);
                let c = Color32::from_rgba_unmultiplied(
                    ((u16::from(col.r()) + u16::from(ROSE.r())) / 2) as u8,
                    ((u16::from(col.g()) + u16::from(ROSE.g())) / 2) as u8,
                    ((u16::from(col.b()) + u16::from(ROSE.b())) / 2) as u8,
                    alpha,
                );
                let bend = 0.35 * (((ii % 3) as f32) - 1.0);
                self.scene.add_floor_arc(
                    Vec3::new(it.pos.0, 0.0, it.pos.1),
                    Vec3::new(rx, 0.0, rz),
                    bend,
                    10,
                    1.1 + strength * 1.4,
                    c,
                );
            }
        }
    }
}

fn tracks_signature(tracks: &[Track]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tracks.len().hash(&mut h);
    for t in tracks {
        t.id.hash(&mut h);
        t.pan.to_bits().hash(&mut h);
        t.volume_db.to_bits().hash(&mut h);
        if let Some([rx, rz]) = t.room_pos {
            1u8.hash(&mut h);
            rx.to_bits().hash(&mut h);
            rz.to_bits().hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::{self, Param};
    use crate::session::Track;
    use crate::studio::{snapshot, test_shared};

    #[test]
    fn empty_session_renders_empty_room_and_adding_tracks_populates_hits() {
        let st = test_shared(Vec::new());
        let ctx = egui::Context::default();
        let keys = Keymap::defaults();
        let mut room = RoomView::default();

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
        let drop_on_first = room.drop_at(room.hits[0].rect.center()).unwrap();
        assert_eq!(drop_on_first.track.map(|(id, _)| id), Some(1));
    }

    #[test]
    fn floor_drag_updates_pan_volume_send_and_persists_in_one_undo_step() {
        let st = test_shared(vec![
            Track::new(1, Kind::Midi, "Keys".into()),
            Track::new(2, Kind::Return, "Verb".into()),
        ]);
        let mut room = RoomView::default();

        // Repeated floor-drag frames coalesce pan + volume + send + room_pos into ONE undo step.
        room.set_track_floor_pos(&st, 1, Some(2), -1.5, 1.2);
        room.set_track_floor_pos(&st, 1, Some(2), 2.2, 0.0);
        room.set_track_floor_pos(&st, 1, Some(2), 2.6, -2.0);

        let s_after = snapshot(&st);
        assert_eq!(s_after.can_undo, Some("Move in room"));
        assert!((s_after.tracks[0].pan - x_to_pan(2.6)).abs() < 1e-4);
        assert!((s_after.tracks[0].volume_db - z_to_volume(-2.0)).abs() < 1e-3);
        assert_eq!(s_after.tracks[0].room_pos, Some([2.6, -2.0]));
        assert!((s_after.tracks[0].send_db(2) - z_to_send_db(-2.0)).abs() < 1e-3);

        // External Mixer pan edit slides room X while preserving Z; Mixer volume edit slides Z.
        let _ = studio::set_param(&st, 1, Param::Pan, automation::pan_norm(-0.75));
        let s_pan = snapshot(&st);
        room.resolve_positions(&s_pan.tracks);
        assert!((room.pos_cache[0].1.0 - pan_to_x(-0.75)).abs() < 1e-4);
        assert!((room.pos_cache[0].1.1 - -2.0).abs() < 1e-4);

        // Undo reverts back to initial placement.
        studio::undo(&st); // undoes set_param Pan
        studio::undo(&st); // undoes Move in room
        let s_undone = snapshot(&st);
        assert_eq!(s_undone.tracks[0].room_pos, None);
        assert!((s_undone.tracks[0].pan - 0.0).abs() < 1e-4);
    }

    #[test]
    fn switching_projects_resets_state_and_large_session_auto_groups() {
        let mut t1 = Track::new(1, Kind::Audio, "Gtr".into());
        t1.room_pos = Some([2.0, -1.0]);
        let st = test_shared(vec![t1]);
        let ctx = egui::Context::default();
        let keys = Keymap::defaults();
        let mut room = RoomView::default();

        let mut s1 = snapshot(&st);
        s1.folder = "/tmp/project-a".into();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    room.show(ui, &s1, &st, &[], &keys);
                });
            },
        );
        assert_eq!(room.filter, RoomFilter::All);

        // Opening a 167-track session auto-switches to Groups and collapses into stage bays.
        let tracks: Vec<Track> = (1..=167)
            .map(|i| Track::new(i, Kind::Audio, format!("Track {i}")))
            .collect();
        let st2 = test_shared(tracks);
        let mut s2 = snapshot(&st2);
        s2.folder = "/tmp/project-b".into();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    room.show(ui, &s2, &st2, &[], &keys);
                });
            },
        );
        assert_eq!(room.filter, RoomFilter::Groups);
        assert_eq!(room.pos_cache.len(), 167);
        assert!(!room.hits.is_empty() && room.hits.len() <= 9);
        assert!(!room.pos_dirty);
    }

    #[test]
    fn room_pos_persists_across_session_json_round_trip() {
        let mut t = Track::new(1, Kind::Midi, "Chime".into());
        t.room_pos = Some([1.75, -1.25]);
        let session = crate::session::Session {
            next: 2,
            tracks: vec![t].into(),
            ..Default::default()
        };
        let encoded = serde_json::to_vec(&session).unwrap();
        let decoded = crate::session::Session::parse(&encoded).unwrap();
        assert_eq!(decoded.tracks[0].room_pos, Some([1.75, -1.25]));
    }
}
