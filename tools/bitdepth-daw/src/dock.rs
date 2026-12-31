//! The device dock, as in LUNA or Ableton: the focused track's plugin
//! chain left to right, each plugin's own face embedded in the window
//! (not floating), under a slim header with its power light, name,
//! preset menu and remove. The dock scrolls sideways; a face partly out
//! of view is clipped to it.
//!
//! Faces are native views over the window, so they hide while anything
//! egui draws on top is open (a menu, the plugin picker, Settings).
//! Main thread only: an editor must close before its plugin's control
//! drops (the plugin host keeps a removed control a while, and the dock
//! closes the editor on the next frame).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

#[cfg(not(target_arch = "wasm32"))]
use bitdepth_editor::{Editor, Rect as At};
use bitdepth_plugins::EditorOwner;
#[cfg(target_arch = "wasm32")]
use editor_web::{Editor, Rect as At};
use eframe::egui::{self, pos2, Align2, Rect, Sense, Stroke, Vec2};

use crate::session::Insert;
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;
use crate::widgets;

/// Height kept clear under the faces for the horizontal scrollbar, px.
const SCROLL_STRIP: f32 = 14.0;
/// The chain navigator under the row: a chip per plugin (click to jump) that
/// also takes the wheel and trackpad, which the plugins' native views swallow.
const NAV_H: f32 = 24.0;
const HEAD: f32 = 26.0;
const GAP: f32 = 8.0;
/// The bottom panel's body height for the dock, by default and at least.
pub const DEFAULT_H: f32 = 340.0;
pub const MIN_H: f32 = 160.0;
/// A plugin without a face of its own gets a box this wide.
const BLANK_W: f32 = 280.0;

enum FaceState {
    Pending,
    Open(Box<Editor>),
    Faceless,
}

struct DockSlot {
    owner: std::sync::Arc<crate::plugins::Labels>,
    face: FaceState,
}

impl DockSlot {
    fn editor(&self) -> Option<&Editor> {
        match &self.face {
            FaceState::Open(e) => Some(e),
            FaceState::Pending | FaceState::Faceless => None,
        }
    }
}

#[derive(Default)]
pub struct Dock {
    slots: HashMap<u32, DockSlot>,
    /// The whole chain in a row, or one plugin alone at full size.
    pub view: View,
    /// Each shown plugin's left edge in the row (px from its start), for the navigator.
    offsets: Vec<(u32, f32)>,
    /// A row position the navigator asked for (applied on the next frame).
    jump: Option<f32>,
    /// What each shown face was given this frame, for `/api/ui`.
    report: Vec<serde_json::Value>,
    /// Why faces are hidden this frame, for `/api/ui`.
    hidden_because: Vec<&'static str>,
    /// The row's scroll offset last frame, px.
    scroll_x: f32,
    /// Where the faces shown this frame are (window points), for
    /// sideways scrolls over them (`dock_scroll`).
    face_rects: Vec<[f32; 4]>,
}

impl Dock {
    /// The bottom panel's height that shows the expanded plugin at its
    /// full size (header and margins included), if one is expanded.
    pub fn expanded_height(&self) -> Option<f32> {
        let uid = self.view.alone()?;
        let e = self.slots.get(&uid).and_then(DockSlot::editor)?;
        // A resizable editor fills what the window gives it (the app
        // clamps this to the window); a fixed one gets its own height.
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(
            e.sizing(),
            bitdepth_editor::sizing::Sizing::Resizable { .. }
        ) {
            return Some(f32::MAX);
        }
        let (_, h) = e.size();
        Some(h as f32 + HEAD + SCROLL_STRIP + NAV_H + 2.0 * GAP)
    }

    /// Show the dock in `ui`'s `area` (the bottom panel's body), or with
    /// `None` only hide the faces. `covered`: something egui draws is
    /// over the faces this frame. Faces not shown (dock closed, another
    /// track, scrolled wholly out of the row, the window unseen) are taken
    /// out of the window, so they cost the main thread nothing.
    pub fn show(
        &mut self,
        ui: Option<(&mut egui::Ui, Rect)>,
        frame: &eframe::Frame,
        s: &Snapshot,
        st: &Shared,
        focus: &mut Option<u32>,
        covered: bool,
    ) -> Option<String> {
        // Drop native views of retired instances, even when the next project reuses their IDs.
        self.slots.retain(|uid, slot| {
            s.plugins
                .get(uid)
                .is_some_and(|current| std::sync::Arc::ptr_eq(&slot.owner, current))
        });
        let track = s.tracks.iter().find(|t| Some(t.id) == s.selected);
        let mut shown = HashSet::new();
        let mut error = None;
        let mut area_shown = None;
        let mut window_h_all = 0.0;
        if let Some((ui, area)) = ui {
            area_shown = Some([area.left(), area.top(), area.width(), area.height()]);
            let window_h = f64::from(ui.ctx().screen_rect().height());
            window_h_all = window_h;
            // A dock preset menu hides only its own face (it drops over that
            // one); any other egui popup could reach any face, so all hide.
            let ours = track.is_some_and(|t| {
                t.inserts
                    .iter()
                    .any(|i| ui.ctx().memory(|m| m.is_popup_open(preset_popup(i.uid))))
            });
            let popup = ui.ctx().memory(|m| m.any_popup_open());
            let visible = !covered && (ours || !popup);
            if covered {
                self.hidden_because.push("covered");
            }
            if popup && !ours {
                self.hidden_because.push("popup");
            }
            // Top down: the row, then the navigator under it (left to
            // right, the full-width row left the navigator no room).
            let mut ui = ui.child_ui(area.shrink(GAP), egui::Layout::top_down(egui::Align::Min));
            let ui = &mut ui;
            ui.set_clip_rect(area);
            // The row's scrollbar stays drawn in its strip (egui's default
            // floating bar is invisible until the pointer nears it).
            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
            match track {
                None => {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new("Select a track to see its plugins").color(DIM),
                        )
                    });
                }
                Some(t) if t.inserts.is_empty() => {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{}: no plugins — add one with + in the mixer's Inserts",
                                t.name
                            ))
                            .color(DIM),
                        )
                    });
                }
                Some(t) => {
                    // The bottom strip stays clear of the plugins' native views
                    // (they take every scroll over them): the scrollbar lives there.
                    let body_h = (ui.available_height() - HEAD - SCROLL_STRIP - NAV_H).max(40.0);
                    // Expanded: that plugin alone (if it is still on this track).
                    let chain: Vec<u32> = t.inserts.iter().map(|i| i.uid).collect();
                    self.view = self.view.step(ViewEvent::Chain(&chain));
                    let one = self.view.alone();
                    let row_h = HEAD + body_h + SCROLL_STRIP;
                    let mut area = egui::ScrollArea::horizontal()
                        .id_source("dock-row")
                        .max_height(row_h)
                        .auto_shrink([false, false])
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                        );
                    if let Some(x) = self.jump.take() {
                        area = area.horizontal_scroll_offset(x.max(0.0));
                    } else {
                        // A sideways swipe over a plugin's own view (which
                        // the window never hears) turns the row.
                        let dx = crate::dock_scroll::take();
                        if dx != 0.0 {
                            area = area.horizontal_scroll_offset((self.scroll_x - dx).max(0.0));
                        }
                    }
                    let mut offsets = Vec::new();
                    let out = area.show(ui, |ui| {
                        let clip = ui.clip_rect();
                        // A mouse wheel turns the row (the faces only scroll by
                        // their headers and the strip under them).
                        crate::widgets::wheel_turns_sideways(ui);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            let origin = ui.min_rect().left();
                            for ins in t.inserts.iter().filter(|i| one.is_none_or(|u| u == i.uid)) {
                                offsets.push((ins.uid, ui.cursor().left() - origin));
                                shown.insert(ins.uid);
                                if let Err(e) = self.device(
                                    ui,
                                    frame,
                                    s,
                                    st,
                                    ins,
                                    focus,
                                    body_h,
                                    clip,
                                    window_h,
                                    visible,
                                    one.is_some(),
                                ) {
                                    error = Some(e);
                                }
                            }
                        });
                    });
                    self.offsets = offsets;
                    let (scroll, view_w) = (out.state.offset.x, out.inner_rect.width());
                    self.scroll_x = scroll;
                    let end = (out.content_size.x - view_w).max(0.0);
                    self.navigator(ui, t, scroll, view_w, end, focus);
                }
            }
        }
        crate::ui_state::publish(
            "dock",
            serde_json::json!({
                "view": format!("{:?}", self.view),
                "area": area_shown,
                "hidden_because": std::mem::take(&mut self.hidden_because),
                "faces": std::mem::take(&mut self.report),
            }),
        );
        // Faces not drawn this frame hide (they stay open for a quick return).
        for (uid, slot) in &self.slots {
            if !shown.contains(uid) {
                if let Some(e) = slot.editor() {
                    e.place(At::new(0.0, 0.0, 1.0, 1.0), None, 1.0, false);
                }
            }
        }
        self.publish_perf(s, &shown);
        crate::dock_scroll::set_faces(window_h_all, std::mem::take(&mut self.face_rects));
        error
    }

    /// Each open editor's cost, for `/api/perf` and Develop.
    #[cfg(not(target_arch = "wasm32"))]
    fn publish_perf(&self, s: &Snapshot, shown: &HashSet<u32>) {
        let mut list = Vec::with_capacity(self.slots.len());
        for (uid, slot) in &self.slots {
            let Some(e) = slot.editor() else { continue };
            let track = s
                .tracks
                .iter()
                .find(|t| t.inserts.iter().any(|i| i.uid == *uid));
            let name = track
                .and_then(|t| t.inserts.iter().find(|i| i.uid == *uid))
                .map_or_else(String::new, |i| i.name.clone());
            list.push(studio::perf::EditorEntry {
                uid: *uid,
                name,
                track: track.map(|t| t.id),
                track_name: track.map_or_else(String::new, |t| t.name.clone()),
                visible: shown.contains(uid) && e.in_window(),
                attached: e.in_window(),
                timing: e.timing().clone(),
            });
        }
        list.sort_by_key(|e| e.uid);
        studio::perf::publish_editors(list);
    }

    #[cfg(target_arch = "wasm32")]
    fn publish_perf(&self, _s: &Snapshot, _shown: &HashSet<u32>) {}

    /// The chain navigator: ‹ ›, then a chip per plugin. Plugins in view are lit;
    /// a click scrolls to one (and focuses it); the wheel or a trackpad swipe
    /// over the strip scrolls the row.
    fn navigator(
        &mut self,
        ui: &mut egui::Ui,
        t: &crate::session::Track,
        scroll: f32,
        view_w: f32,
        end: f32,
        focus: &mut Option<u32>,
    ) {
        let (strip, hover) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), NAV_H), Sense::hover());
        let p = ui.painter().clone();
        p.rect_filled(strip, 3.0, PANEL);
        if hover.hovered() {
            let d = ui.input(|i| i.raw_scroll_delta);
            let dx = if d.x.abs() > d.y.abs() { -d.x } else { -d.y };
            if dx != 0.0 {
                self.jump = Some((scroll + dx).clamp(0.0, end));
            }
        }
        let mut x = strip.left() + 4.0;
        let step = |dir: f32, label: &str, x: &mut f32, ui: &mut egui::Ui, me: &mut Self| {
            let r = Rect::from_min_size(pos2(*x, strip.top() + 3.0), Vec2::new(20.0, NAV_H - 6.0));
            let resp = ui
                .interact(r, ui.id().with(("dock-nav", label)), Sense::click())
                .on_hover_text(if dir < 0.0 {
                    "Previous plugins"
                } else {
                    "Next plugins"
                });
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                sans(VALUE),
                if resp.hovered() { FG } else { DIM },
            );
            if resp.clicked() {
                me.jump = Some((scroll + dir * view_w * 0.8).clamp(0.0, end));
            }
            *x = r.right() + 4.0;
        };
        step(-1.0, "‹", &mut x, ui, self);
        let offsets = self.offsets.clone();
        let next_x = |uid: u32| {
            offsets
                .iter()
                .position(|(u, _)| *u == uid)
                .and_then(|k| offsets.get(k + 1))
                .map(|(_, o)| *o)
        };
        for ins in &t.inserts {
            let Some(&(_, at)) = offsets.iter().find(|(u, _)| *u == ins.uid) else {
                continue;
            };
            let right = next_x(ins.uid).unwrap_or(at + BLANK_W);
            let in_view = right > scroll + 1.0 && at < scroll + view_w - 1.0;
            let galley = ui
                .painter()
                .layout_no_wrap(ins.name.clone(), sans(BODY), FG);
            let w = galley.size().x + 16.0;
            if x + w > strip.right() - 28.0 {
                p.text(
                    pos2(x, strip.center().y),
                    Align2::LEFT_CENTER,
                    "…",
                    sans(TITLE),
                    DIM,
                );
                break;
            }
            let r = Rect::from_min_size(pos2(x, strip.top() + 3.0), Vec2::new(w, NAV_H - 6.0));
            let resp = ui
                .interact(r, ui.id().with(("dock-chip", ins.uid)), Sense::click())
                .on_hover_text(format!("Show {}", ins.name));
            let focused = *focus == Some(ins.uid);
            p.rect_filled(r, 3.0, if in_view { RAISE } else { PANEL });
            p.rect_stroke(
                r,
                3.0,
                Stroke::new(
                    1.0_f32,
                    if focused {
                        AMBER.gamma_multiply(0.7)
                    } else if in_view {
                        LINE
                    } else {
                        PANEL
                    },
                ),
            );
            let ink = if ins.bypass {
                DIM
            } else if in_view || resp.hovered() {
                FG
            } else {
                DIM
            };
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                &ins.name,
                sans(BODY),
                ink,
            );
            if resp.clicked() {
                self.jump = Some(at.min(end));
                *focus = Some(ins.uid);
            }
            x = r.right() + 4.0;
        }
        let mut rx = strip.right() - 24.0;
        step(1.0, "›", &mut rx, ui, self);
    }

    /// One plugin: header, then its face fitted to the dock's height.
    #[allow(clippy::too_many_arguments)]
    fn device(
        &mut self,
        ui: &mut egui::Ui,
        frame: &eframe::Frame,
        s: &Snapshot,
        st: &Shared,
        ins: &Insert,
        focus: &mut Option<u32>,
        body_h: f32,
        clip: Rect,
        window_h: f64,
        visible: bool,
        alone: bool,
    ) -> Result<(), String> {
        let opened = if let Some(owner) = s.plugins.get(&ins.uid) {
            self.slots.entry(ins.uid).or_insert_with(|| DockSlot {
                owner: owner.clone(),
                face: FaceState::Pending,
            });
            self.editor(frame, st, ins.uid)
        } else {
            Ok(())
        };
        // The space offered: the dock's height (and, shown alone, the
        // row's width). A resizable editor is resized to it; a fixed one
        // is scaled down below.
        let row_w = f64::from((clip.width() - 2.0).max(BLANK_W));
        let (nw, nh) = self.slots.get(&ins.uid).and_then(DockSlot::editor).map_or(
            (f64::from(BLANK_W), f64::from(body_h)),
            |e| {
                let (w, _) = e.size();
                let space_w = if alone { row_w } else { w.min(row_w) };
                e.fit((space_w, f64::from(body_h)))
            },
        );
        // A fixed editor is scaled to fit the height (the row scrolls
        // sideways; shown alone, the width too). A resizable one is never
        // scaled: it was resized as near the space as its limits allow,
        // and what still overflows is cut (many draw on their own GPU
        // layer and ignore AppKit's bounds scaling, showing a corner).
        let resizable = self
            .slots
            .get(&ins.uid)
            .and_then(DockSlot::editor)
            .is_some_and(|e| {
                matches!(
                    e.sizing(),
                    bitdepth_editor::sizing::Sizing::Resizable { .. }
                )
            });
        let scale = if resizable {
            1.0
        } else {
            (f64::from(body_h) / nh)
                .min(if alone { row_w / nw } else { f64::INFINITY })
                .min(1.0)
        };
        let (w, h) = ((nw * scale) as f32, (nh * scale) as f32);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(w.max(BLANK_W), HEAD + body_h), Sense::hover());
        let p = ui.painter().clone();
        let focused = *focus == Some(ins.uid);
        p.rect_filled(rect, 4.0, PANEL);
        p.rect_stroke(
            rect,
            4.0,
            Stroke::new(
                1.0_f32,
                if focused {
                    AMBER.gamma_multiply(0.6)
                } else {
                    LINE
                },
            ),
        );
        let head = Rect::from_min_size(rect.min, Vec2::new(rect.width(), HEAD));
        // Power light.
        let power =
            Rect::from_center_size(pos2(head.left() + 12.0, head.center().y), Vec2::splat(14.0));
        if widgets::power(ui, power, ("dock-power", ins.uid), ins.bypass, 4.0) {
            studio::toggle_bypass(st, ins.uid);
        }
        // Name (click to focus).
        let name = Rect::from_min_max(
            pos2(power.right() + 4.0, head.top()),
            pos2(head.right() - 220.0, head.bottom()),
        );
        let named = ui
            .interact(name, ui.id().with(("dock-name", ins.uid)), Sense::click())
            .on_hover_text("Click to focus; double-click to expand");
        if named.clicked() {
            *focus = Some(ins.uid);
        }
        let is_expanded = self.view.alone() == Some(ins.uid);
        if named.double_clicked() {
            self.view = self.view.step(ViewEvent::Toggle(ins.uid));
        }
        widgets::text_fit(
            &p.with_clip_rect(name),
            name.left_center(),
            Align2::LEFT_CENTER,
            &ins.name,
            sans(TITLE),
            if ins.bypass { DIM } else { FG },
            name.width(),
        );
        // Presets.
        let presets = s
            .plugins
            .get(&ins.uid)
            .map(|l| l.presets.clone())
            .unwrap_or_default();
        {
            let r = Rect::from_min_size(
                pos2(head.right() - 146.0, head.top() + 3.0),
                Vec2::new(120.0, HEAD - 6.0),
            );
            let mut c = ui.child_ui(r, egui::Layout::left_to_right(egui::Align::Center));
            c.style_mut().override_font_id = Some(sans(BODY));
            let id = preset_popup(ins.uid);
            let button = c.add_sized(
                r.size(),
                egui::Button::new(egui::RichText::new("Presets  ▾").size(BODY)),
            );
            if button.clicked() {
                c.memory_mut(|m| m.toggle_popup(id));
            }
            egui::popup_below_widget(&c, id, &button, |ui| {
                ui.set_min_width(r.width());
                for (i, name) in presets.iter().enumerate() {
                    if ui.selectable_label(false, name).clicked() {
                        studio::apply_plugin_preset(st, ins.uid, i);
                    }
                }
                ui.separator();
                if ui.button("Save preset…").clicked() {
                    ui.close_menu();
                    let folder_name: String = ins
                        .name
                        .chars()
                        .map(|c| {
                            if c.is_control() || matches!(c, '/' | '\\' | ':') {
                                '_'
                            } else {
                                c
                            }
                        })
                        .collect();
                    let mut preset_dir = crate::presets::standard_folders(&crate::projects::home())
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| crate::projects::home().join("Presets"));
                    preset_dir.push("Bitdepth");
                    preset_dir.push(folder_name);
                    let _ = std::fs::create_dir_all(&preset_dir);
                    if let Some(mut path) = crate::finder::FileDialog::new()
                        .set_title("Save Plugin Preset")
                        .set_directory(preset_dir)
                        .set_file_name(format!("{}.vstpreset", ins.name))
                        .save_file()
                    {
                        if !path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("vstpreset"))
                        {
                            path.set_extension("vstpreset");
                        }
                        let _ = studio::save_plugin_preset(st, ins.uid, &path);
                    }
                }
            });
        }
        // Expand: this plugin alone at its full size, as tall as the window
        // allows (and back). A labelled button, so it is easy to find.
        let ex = Rect::from_min_size(
            pos2(head.right() - 214.0, head.top() + 3.0),
            Vec2::new(62.0, HEAD - 6.0),
        );
        let er = ui
            .interact(ex, ui.id().with(("dock-expand", ins.uid)), Sense::click())
            .on_hover_text(if is_expanded {
                "Back to all plugins"
            } else {
                "Show this plugin alone at full size"
            });
        let ink = if er.hovered() || is_expanded { FG } else { DIM };
        p.rect_filled(
            ex,
            3.0,
            if is_expanded {
                AMBER.gamma_multiply(0.25)
            } else if er.hovered() {
                LINE
            } else {
                PANEL
            },
        );
        p.rect_stroke(
            ex,
            3.0,
            Stroke::new(
                1.0_f32,
                if is_expanded {
                    AMBER.gamma_multiply(0.7)
                } else {
                    LINE
                },
            ),
        );
        let (c, k) = (pos2(ex.left() + 11.0, ex.center().y), 3.5);
        for (sx, sy) in [(-1.0, -1.0), (1.0, 1.0)] {
            // Two corner brackets pointing out (expand) or in (collapse).
            let o = c + Vec2::new(sx * k, sy * k);
            let d = if is_expanded { -2.5 } else { 2.5 } * if sx > 0.0 { -1.0 } else { 1.0 };
            p.line_segment([o, o + Vec2::new(d, 0.0)], Stroke::new(1.3_f32, ink));
            p.line_segment([o, o + Vec2::new(0.0, d)], Stroke::new(1.3_f32, ink));
        }
        p.text(
            pos2(ex.left() + 21.0, ex.center().y),
            Align2::LEFT_CENTER,
            if is_expanded { "Shrink" } else { "Expand" },
            sans(BODY),
            ink,
        );
        if er.clicked() {
            self.view = self.view.step(ViewEvent::Toggle(ins.uid));
        }
        // Remove.
        let x = Rect::from_center_size(
            pos2(head.right() - 12.0, head.center().y),
            Vec2::splat(14.0),
        );
        let xr = ui
            .interact(x, ui.id().with(("dock-del", ins.uid)), Sense::click())
            .on_hover_text("Remove");
        let ink = if xr.hovered() { RED } else { DIM };
        widgets::cross(&p, x.center(), 3.5, Stroke::new(1.3_f32, ink));
        if xr.clicked() {
            studio::remove_insert(st, ins.uid);
        }
        // The face.
        let body = Rect::from_min_size(
            pos2(rect.left(), head.bottom()),
            Vec2::new(rect.width(), body_h),
        );
        let visible = visible && !ui.ctx().memory(|m| m.is_popup_open(preset_popup(ins.uid)));
        match self.slots.get(&ins.uid).and_then(DockSlot::editor) {
            Some(e) => {
                let at = Rect::from_min_size(
                    pos2(body.center().x - w / 2.0, body.top()),
                    Vec2::new(w, h),
                );
                let bound = clip.intersect(body);
                // Scrolled wholly out of the row: out of the window too.
                let visible = visible && bound.width() > 0.5 && bound.height() > 0.5;
                if visible {
                    self.face_rects.push([
                        bound.left(),
                        bound.top(),
                        bound.width(),
                        bound.height(),
                    ]);
                }
                let r = |r: Rect| [r.left(), r.top(), r.width(), r.height()];
                self.report.push(serde_json::json!({
                    "uid": ins.uid,
                    "sizing": format!("{:?}", e.sizing()),
                    "natural": [nw, nh],
                    "at": r(at),
                    "body": r(body),
                    "clip": r(clip),
                    "visible": visible,
                    "screen": e.screen_rect().map(|s| [s.x, s.y, s.w, s.h]),
                    "child": e.child_frame().map(|s| [s.x, s.y, s.w, s.h]),
                }));
                e.place(
                    At::new(
                        at.left().into(),
                        at.top().into(),
                        at.width().into(),
                        at.height().into(),
                    ),
                    Some(At::new(
                        bound.left().into(),
                        bound.top().into(),
                        bound.width().into(),
                        bound.height().into(),
                    )),
                    window_h,
                    visible,
                );
            }
            None => {
                let n = s.plugins.get(&ins.uid).map_or(0, |l| l.params.len());
                p.text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    format!("No editor\n{n} parameters — automate them in the track's lanes"),
                    sans(BODY),
                    DIM,
                );
            }
        }
        opened
    }

    /// Open insert `uid`'s editor if it is not open (once; a plugin
    /// whose editor will not open is not asked again).
    #[cfg(not(target_arch = "wasm32"))]
    fn editor(&mut self, frame: &eframe::Frame, st: &Shared, uid: u32) -> Result<(), String> {
        let Some(slot) = self.slots.get_mut(&uid) else {
            return Ok(());
        };
        if !matches!(slot.face, FaceState::Pending) {
            return Ok(());
        }
        let Some(parent) = bitdepth_editor::parent_view(frame) else {
            return Ok(());
        };
        let Some(owner) = studio::editor_owner(st, uid) else {
            slot.face = FaceState::Faceless;
            return Ok(());
        };
        // SAFETY: main thread (the window's frame); the owner comes from a
        // loaded insert's control, which the plugin host keeps alive past
        // this editor (the dock closes an editor the frame its insert
        // leaves the session, the host drops a removed control seconds
        // later); the parent is this frame's window.
        match unsafe { open(owner, parent) } {
            Ok(e) => {
                slot.face = FaceState::Open(Box::new(e));
                Ok(())
            }
            Err(e) => {
                slot.face = FaceState::Faceless;
                Err(format!("could not open the plugin's editor: {e}"))
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn editor(&mut self, _frame: &eframe::Frame, _st: &Shared, uid: u32) -> Result<(), String> {
        if let Some(slot) = self.slots.get_mut(&uid) {
            if matches!(slot.face, FaceState::Pending) {
                slot.face = FaceState::Open(Box::new(Editor));
            }
        }
        Ok(())
    }
}

/// What the dock shows, as a small state machine: the chain in a row,
/// or one plugin alone at its full size. Every change goes through
/// [`View::step`] (pure), so no event can leave it showing a plugin
/// that is not on the focused track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Row,
    Alone(u32),
}

/// What can happen to the view.
#[derive(Clone, Copy, Debug)]
pub enum ViewEvent<'a> {
    /// Expand button or double-click on plugin `uid`'s header: alone ⇄ row.
    Toggle(u32),
    /// Show `uid` alone (a double-click on it in the mixer's inserts).
    Expand(u32),
    /// Back to the row.
    Shrink,
    /// The focused track's chain is now these plugins (every frame).
    Chain(&'a [u32]),
}

impl View {
    pub fn alone(self) -> Option<u32> {
        match self {
            View::Row => None,
            View::Alone(u) => Some(u),
        }
    }

    #[must_use]
    pub fn step(self, event: ViewEvent<'_>) -> View {
        match (self, event) {
            (View::Alone(u), ViewEvent::Toggle(v)) if u == v => View::Row,
            (_, ViewEvent::Toggle(v) | ViewEvent::Expand(v)) => View::Alone(v),
            (_, ViewEvent::Shrink) => View::Row,
            // The plugin shown alone left the track (removed, or another
            // track was focused): back to the row.
            (View::Alone(u), ViewEvent::Chain(c)) if !c.contains(&u) => View::Row,
            (v, ViewEvent::Chain(_)) => v,
        }
    }
}

/// Insert `uid`'s preset menu (its own id, so the dock can tell it is open).
fn preset_popup(uid: u32) -> egui::Id {
    egui::Id::new(("dock-preset-popup", uid))
}

/// A plugin's own editor from `owner`, embedded in the window `parent`
/// (`bitdepth_editor::parent_view`).
///
/// # Safety
/// Main thread; `owner` comes from a loaded insert's control and
/// `parent` is the live window's, both outliving the editor.
#[cfg(not(target_arch = "wasm32"))]
unsafe fn open(
    owner: EditorOwner,
    parent: *mut c_void,
) -> Result<Editor, bitdepth_editor::EditorError> {
    // SAFETY: the caller's contract.
    unsafe {
        match owner {
            EditorOwner::Vst3(o) => Editor::open_vst3(o, parent),
            EditorOwner::Clap(p) => Editor::open_clap(p, parent),
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod editor_web {
    pub struct Rect {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }
    impl Rect {
        pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
            Self { x, y, w, h }
        }
    }
    pub struct Editor;
    impl Editor {
        pub fn size(&self) -> (f64, f64) {
            (360.0, 220.0)
        }
        pub fn place(&self, _at: Rect, _clip: Option<Rect>, _scale: f64, _visible: bool) {}
        pub fn hide(&self) {}
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;

    fn views() -> [View; 3] {
        [View::Row, View::Alone(1), View::Alone(9)]
    }

    fn events() -> Vec<ViewEvent<'static>> {
        vec![
            ViewEvent::Toggle(1),
            ViewEvent::Toggle(2),
            ViewEvent::Expand(1),
            ViewEvent::Expand(3),
            ViewEvent::Shrink,
            ViewEvent::Chain(&[1, 2]),
            ViewEvent::Chain(&[]),
        ]
    }

    /// Every view × event lands in a view; after a chain is reported, a
    /// plugin shown alone is on it; toggling twice returns where it was
    /// (for a plugin on the chain); shrinking always shows the row.
    #[test]
    fn every_transition_is_total_and_keeps_its_invariants() {
        for v in views() {
            for e in events() {
                let next = v.step(e);
                if let ViewEvent::Chain(c) = e {
                    assert!(
                        next.alone().is_none_or(|u| c.contains(&u)),
                        "{v:?} + {e:?} = {next:?}"
                    );
                }
                if let ViewEvent::Toggle(u) = e {
                    assert_eq!(
                        next.step(ViewEvent::Toggle(u)).step(ViewEvent::Toggle(u)),
                        next
                    );
                }
                if matches!(e, ViewEvent::Shrink) {
                    assert_eq!(next, View::Row);
                }
            }
        }
    }

    #[test]
    fn a_removed_plugin_returns_the_dock_to_the_row() {
        let v = View::Row.step(ViewEvent::Expand(7));
        assert_eq!(v.step(ViewEvent::Chain(&[7, 8])), View::Alone(7));
        assert_eq!(v.step(ViewEvent::Chain(&[8])), View::Row);
    }
}
