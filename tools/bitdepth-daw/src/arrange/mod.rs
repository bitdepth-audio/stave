//! The arrangement: a bar ruler over one row per track (header + clip
//! lane), each track's unfolded automation lanes under it, and the
//! buttons for new tracks. The grid runs under everything.

mod clips;
mod header;
mod lane;
mod summary;
mod timeline;
mod view;

use eframe::egui::{self, Rect, RichText, Sense, Vec2};

use crate::keys::{Command, Keymap};
use crate::session::return_letters;
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;
use crate::widgets::{self, rule};
use clips::ClipEdit;
use header::Act;
use lane::LaneEdit;
use view::View;

pub const HEAD_W: f32 = 188.0;
const LANE_H: f32 = 56.0;
const AUTO_H: f32 = 48.0;
const RULER_H: f32 = 22.0;
/// How far each group level indents its tracks' headers.
const INDENT: f32 = 10.0;

#[derive(Default)]
pub struct Arrange {
    /// The track name being typed, while its field has focus.
    naming: Option<header::Naming>,
    /// The take being recorded, drawn from the input level.
    rec_peaks: Vec<f32>,
    was_recording: bool,
    edit: LaneEdit,
    pub clips: ClipEdit,
    pub open_effects: bool,
    /// Audio tracks' clip lanes as last drawn (where a dragged clip can land).
    rows: Vec<(u32, Rect)>,
    /// The song time at the left edge, and the seconds shown (None = fit
    /// the song, at least 16 bars).
    start: f64,
    zoom: Option<f64>,
    /// Set when someone scrolls the arrangement by hand while it is
    /// following the playhead: the window turns Follow off (as Ableton
    /// does), so the view stays where they put it.
    pub stop_following: bool,
    /// Where a drop lands, as last drawn: the time axis over the track
    /// area, and every track's row (header and lane).
    drop: Option<(View, Rect)>,
    drop_rows: Vec<(u32, Rect)>,
    /// A track whose name field takes the keyboard next frame (a new group).
    pub rename: Option<u32>,
    /// Chord or key typed into the global harmony lane.
    harmony_name: String,
}

/// Where something dropped on the arrangement lands: the track row under
/// it (and its rect), and the grid beat under it (none over the headers).
pub struct DropAt {
    pub track: Option<(u32, Rect)>,
    pub beat: Option<f64>,
}

/// What the arrangement needs from the window.
pub struct Ctx<'a> {
    /// Input level (dB, falling) and the latest input peak.
    pub rec_db: f32,
    pub input_peak: f32,
    pub draw_mode: bool,
    /// Page along with the playhead while playing.
    pub follow: bool,
    pub keys: &'a Keymap,
}

impl Arrange {
    /// Draw the arrangement; returns a command a "+ track" button fired
    /// and an error to show.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        s: &Snapshot,
        st: &Shared,
        cx: &Ctx,
    ) -> (Option<Command>, Option<String>) {
        if s.activity.is_recording() {
            if !self.was_recording {
                self.rec_peaks.clear();
            }
            self.rec_peaks.push(cx.input_peak);
        }
        self.was_recording = s.activity.is_recording();
        // The view spans at least 16 bars, and always the longest clip.
        let rec_len = if s.activity.is_recording() {
            s.position * 1.1 + 2.0
        } else {
            0.0
        };
        let tempo = s.transport.tempo;
        let longest = s
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .map(|c| c.end(tempo) * 60.0 / tempo * 1.1)
            .fold(rec_len, f64::max);
        let fit = (s.transport.bar_seconds() * 16.0).max(longest);
        let span = self.zoom.unwrap_or(fit);
        let full = ui.max_rect();
        let ruler = Rect::from_min_size(full.min, Vec2::new(full.width(), RULER_H));
        let body = Rect::from_min_max(egui::pos2(full.left(), ruler.bottom()), full.max);
        let lanes_x = egui::Rangef::new(full.left() + HEAD_W, full.right());
        // Scroll sideways (trackpad, or Shift + wheel) and zoom (⌘ + wheel) over the lanes.
        if ui.rect_contains_pointer(Rect::from_x_y_ranges(lanes_x, full.y_range())) {
            let (delta, zoom, shift) =
                ui.input(|i| (i.raw_scroll_delta, i.zoom_delta(), i.modifiers.shift));
            let dx = if shift && delta.x == 0.0 {
                delta.y
            } else {
                delta.x
            };
            if zoom != 1.0 {
                self.zoom = Some((span / f64::from(zoom)).clamp(1.0, 3600.0));
            } else if dx != 0.0 {
                self.start =
                    (self.start - f64::from(dx) / f64::from(lanes_x.span()) * span).max(0.0);
                if cx.follow && s.activity.is_transport() {
                    self.stop_following = true;
                }
            }
        }
        // Follow: page along so the playhead stays on screen.
        if cx.follow
            && !self.stop_following
            && s.activity.is_transport()
            && (s.position >= self.start + span || s.position < self.start)
        {
            self.start = (s.position - span * 0.02).max(0.0);
        }
        let view = View::new(lanes_x.min, lanes_x.span(), self.start, span, &s.transport);
        self.drop = Some((view, body));
        let p = ui.painter();
        p.rect_filled(
            Rect::from_x_y_ranges(full.left()..=lanes_x.min, body.y_range()),
            0.0,
            PANEL,
        );
        rule(
            p,
            egui::pos2(lanes_x.min, body.top()),
            egui::pos2(lanes_x.min, body.bottom()),
        );
        timeline::draw_grid(p, Rect::from_x_y_ranges(lanes_x, body.y_range()), &view, s);
        timeline::ruler(
            ui,
            Rect::from_x_y_ranges(lanes_x, ruler.y_range()),
            &view,
            s,
            st,
        );
        ui.allocate_exact_size(Vec2::new(full.width(), RULER_H), Sense::hover());

        let (mut fired, mut failed) = (None, None);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut acts = Vec::new();
                let mut rows = Vec::new();
                self.drop_rows.clear();
                let (global_row, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), LANE_H), Sense::hover());
                if ui.is_rect_visible(global_row) {
                    let selected_clip = self.clips.selected.first().copied();
                    if let Some(e) = harmony_row(
                        ui,
                        global_row,
                        &view,
                        s,
                        st,
                        selected_clip,
                        &mut self.harmony_name,
                    ) {
                        failed = Some(e);
                    }
                }
                let letters = return_letters(&s.tracks);
                let nodes = crate::session::groups::nodes(&s.tracks);
                for (i, t) in s.tracks.iter().enumerate() {
                    let node = &nodes[i];
                    // Folded away inside a group: no row at all.
                    if node.hidden {
                        continue;
                    }
                    let (row, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), LANE_H),
                        Sense::hover(),
                    );
                    self.drop_rows.push((t.id, row));
                    let full_head = Rect::from_min_size(row.min, Vec2::new(HEAD_W, LANE_H));
                    let indent = INDENT * node.depth as f32;
                    let head = Rect::from_min_max(
                        egui::pos2(full_head.left() + indent, full_head.top()),
                        full_head.max,
                    );
                    let lane =
                        Rect::from_min_max(egui::pos2(row.min.x + HEAD_W, row.min.y), row.max);
                    let letter = letters.iter().find(|l| l.0 == t.id).map(|l| l.1);
                    // Off-screen rows only take their space: with ~100 tracks,
                    // building every header's widgets was most of a frame.
                    if self.rename == Some(t.id) {
                        ui.memory_mut(|m| m.request_focus(header::name_id(t.id)));
                        self.rename = None;
                    }
                    if ui.is_rect_visible(row) {
                        if indent > 0.0 {
                            summary::indent(ui.painter(), full_head, &s.tracks, &nodes, i, INDENT);
                        }
                        header::track(
                            ui,
                            head,
                            t,
                            letter,
                            node,
                            s.selected == Some(t.id) || s.selected_tracks.contains(&t.id),
                            &mut self.naming,
                            st,
                            cx.keys,
                            &mut acts,
                        );
                    }
                    rule(ui.painter(), row.left_bottom(), row.right_bottom());
                    // The shared device meter describes hardware inputs. Plugin inputs have their own mixer meters.
                    if t.plugin_input.is_none() && s.rec_tracks.contains(&t.id) {
                        // Input meter down the header's right edge while recording.
                        let m = Rect::from_min_max(
                            egui::pos2(head.right() - 7.0, head.top() + 8.0),
                            egui::pos2(head.right() - 3.0, head.bottom() - 8.0),
                        );
                        let level = widgets::level_colour(cx.rec_db, -3.0);
                        widgets::bar(ui.painter(), m, (cx.rec_db + 60.0) / 60.0, level);
                        let from = s.transport.seconds(s.transport.start);
                        timeline::draw_wave(
                            ui.painter(),
                            lane,
                            &view,
                            &self.rec_peaks,
                            from,
                            s.position - from,
                            RED,
                        );
                    }
                    if t.is_group() {
                        // What its tracks play, in brief, where it can be seen.
                        if ui.is_rect_visible(row) {
                            let end = crate::session::groups::subtree_end(&s.tracks, i);
                            summary::clips(
                                ui,
                                lane,
                                &view,
                                &s.tracks[i + 1..end],
                                &nodes[i + 1..end],
                            );
                        }
                    } else if t.kind != crate::session::Kind::Return {
                        rows.push((t.id, lane));
                        if (ui.is_rect_visible(row) || self.clips.dragging_track(t))
                            && self.clips.lane(ui, lane, &view, t, s, st)
                        {
                            self.edit.blur();
                        }
                    }
                    if t.show_lanes {
                        let choices = studio::choices(t, &s.tracks, &s.plugins);
                        for (i, &param) in t.lanes.iter().enumerate() {
                            let (row, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), AUTO_H),
                                Sense::hover(),
                            );
                            let head = Rect::from_min_size(row.min, Vec2::new(HEAD_W, AUTO_H));
                            let area = Rect::from_min_max(
                                egui::pos2(row.min.x + HEAD_W, row.min.y),
                                row.max,
                            );
                            if ui.is_rect_visible(row) {
                                header::lane(
                                    ui, head, t, i, param, &choices, &letters, &s.plugins, s.beat,
                                    &mut acts,
                                );
                            }
                            if self.edit.show(ui, area, &view, t, param, cx.draw_mode, st) {
                                self.clips.selected.clear();
                            }
                        }
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for (cmd, label) in [
                            (Command::NewAudioTrack, "+ Audio track"),
                            (Command::NewMidiTrack, "+ MIDI track"),
                            (Command::NewReturnTrack, "+ Return track"),
                        ] {
                            let text = format!("{label}   {}", cx.keys.label(cmd));
                            if ui
                                .add_sized(
                                    [HEAD_W - 24.0, 22.0],
                                    egui::Button::new(RichText::new(text).color(DIM)).fill(RAISE),
                                )
                                .on_hover_text(cmd.title())
                                .clicked()
                            {
                                fired = Some(cmd);
                            }
                        }
                    });
                });
                self.clips.overlay(ui, &view, s, st, &rows);
                self.rows = rows;
                for a in acts {
                    match a {
                        Act::Select(id) => studio::select(st, id),
                        Act::SelectToggle(id) => studio::select_toggle(st, id),
                        Act::SelectRange(id) => studio::select_range(st, id),
                        Act::Group(id) => {
                            // From a track's menu: it and the selection it is in.
                            if !s.selected_tracks.contains(&id) {
                                studio::select(st, id);
                            }
                            match studio::group_tracks(st, &[]) {
                                Ok(g) => self.rename = Some(g),
                                Err(e) => failed = Some(e),
                            }
                        }
                        Act::Ungroup(id) => failed = studio::ungroup_tracks(st, &[id]).err(),
                        Act::FoldGroup(id, on) => failed = studio::set_folded(st, id, on).err(),
                        Act::Effects(id) => {
                            studio::select(st, id);
                            self.open_effects = true;
                        }
                        Act::Mute(id) => _ = studio::toggle_mute(st, id),
                        Act::Solo(id) => _ = studio::edit_track(st, id, |t| t.solo = !t.solo),
                        Act::Arm(id) => _ = studio::toggle_arm(st, id),
                        Act::Fold(id) => studio::toggle_lanes(st, id),
                        Act::AddLane(id) => studio::add_lane(st, id),
                        Act::HideLane(id, i) => studio::remove_lane(st, id, i),
                        Act::SetLane(id, i, p) => studio::set_lane(st, id, i, p),
                        Act::Duplicate(id) => failed = studio::duplicate_track(st, id).err(),
                        Act::Bounce(id) => failed = studio::bounce(st, id).err(),
                        Act::Freeze(id, on) => failed = studio::freeze(st, id, on).err(),
                    }
                }
            });
        self.clips.finish_frame(ui.ctx());
        (fired, failed)
    }

    /// Where something dropped at `pos` lands (None outside the tracks' area).
    pub fn drop_at(&self, pos: egui::Pos2) -> Option<DropAt> {
        let (view, area) = self.drop?;
        if !area.contains(pos) {
            return None;
        }
        let track = self
            .drop_rows
            .iter()
            .find(|(_, r)| r.y_range().contains(pos.y))
            .copied();
        let beat = (pos.x >= view.left).then(|| view.snap(view.beat_of_x(pos.x)).max(0.0));
        Some(DropAt { track, beat })
    }

    /// Delete: the selected breakpoints if a lane has them, else the
    /// selected clips.
    pub fn delete(&mut self, st: &Shared, s: &Snapshot) {
        if self.edit.has_selection() {
            self.edit.delete(st, s)
        } else {
            self.clips.delete(st)
        }
    }

    pub fn copy(&mut self, st: &Shared, s: &Snapshot) {
        if self.edit.has_selection() {
            self.edit.copy(s)
        } else {
            self.clips.copy(st)
        }
    }

    /// Paste into the focused lane if one has a selection, else clips onto
    /// the selected track; both at the start marker.
    pub fn paste(&mut self, st: &Shared, s: &Snapshot) {
        if self.edit.has_selection() {
            self.edit.paste(st, s)
        } else {
            self.clips.paste(st, s)
        }
    }
}

/// The global harmony lane: named changes along the song axis, with a
/// small name entry in its header and changes on the beat grid that drag
/// to move and right-click to remove.
fn harmony_row(
    ui: &mut egui::Ui,
    row: Rect,
    view: &View,
    s: &Snapshot,
    st: &Shared,
    selected_clip: Option<u32>,
    name: &mut String,
) -> Option<String> {
    let head = Rect::from_min_size(row.min, Vec2::new(HEAD_W, LANE_H));
    let lane = Rect::from_min_max(egui::pos2(row.min.x + HEAD_W, row.min.y), row.max);
    let p = ui.painter();
    p.rect_filled(head, 0.0, PANEL);
    p.rect_filled(lane, 0.0, GROUND);
    p.text(
        head.left_center() + Vec2::new(7.0, -16.0),
        egui::Align2::LEFT_CENTER,
        "Harmony",
        sans(BODY),
        FG,
    );
    let mut error = None;
    let detect = Rect::from_min_size(head.min + Vec2::new(7.0, 25.0), Vec2::new(49.0, 24.0));
    if ui
        .put(
            detect,
            egui::Button::new(egui::RichText::new("Detect").size(MARK)),
        )
        .on_hover_text("Detect chords from the selected MIDI clip")
        .clicked()
    {
        match selected_clip {
            Some(id) => {
                if let Err(e) = studio::detect_harmony(st, id, 1.0, true) {
                    error = Some(e);
                }
            }
            None => error = Some("select a MIDI clip to detect its harmony".into()),
        }
    }
    let input = Rect::from_min_size(head.min + Vec2::new(60.0, 25.0), Vec2::new(78.0, 24.0));
    ui.put(
        input,
        egui::TextEdit::singleline(name)
            .hint_text("Chord or key")
            .desired_width(78.0),
    );
    let set = Rect::from_min_size(head.min + Vec2::new(141.0, 25.0), Vec2::new(38.0, 24.0));
    if ui
        .put(
            set,
            egui::Button::new(egui::RichText::new("Set").size(MARK)),
        )
        .clicked()
    {
        let beat = view.snap(s.beat);
        match crate::harmony::read_chord(name.trim()) {
            Ok(chord) => {
                if let Err(e) = studio::set_chord(st, beat, chord) {
                    error = Some(e);
                } else {
                    name.clear();
                }
            }
            Err(chord_error) => match crate::harmony::read_key(name.trim()) {
                Ok(key) => {
                    if let Err(e) = studio::set_key(st, beat, key) {
                        error = Some(e);
                    } else {
                        name.clear();
                    }
                }
                Err(key_error) => error = Some(format!("{chord_error}; {key_error}")),
            },
        }
    }

    let p = ui.painter();
    rule(p, row.left_bottom(), row.right_bottom());
    let draw_change =
        |ui: &mut egui::Ui,
         at: f64,
         y: f32,
         label: String,
         color: egui::Color32,
         id: egui::Id,
         move_to: &mut dyn FnMut(Option<f64>) -> Result<(), String>| {
            let x = view.x_of_beat(at);
            if x < lane.left() - 70.0 || x > lane.right() {
                return None;
            }
            let x = x.clamp(lane.left(), (lane.right() - 68.0).max(lane.left()));
            let r = Rect::from_min_size(egui::pos2(x, y), Vec2::new(68.0, 19.0));
            ui.painter().rect_filled(r, 3.0, color.gamma_multiply(0.7));
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                label,
                sans(MARK),
                FG,
            );
            let response = ui
                .interact(r, id, Sense::click_and_drag())
                .on_hover_text("Drag to move; right-click to remove");
            if response.secondary_clicked() {
                return move_to(None).err();
            }
            if response.drag_stopped() {
                if let Some(pos) = response.interact_pointer_pos() {
                    return move_to(Some(view.snap(view.beat_of_x(pos.x)))).err();
                }
            }
            None
        };
    let mut first_error = error;
    for (i, change) in s.harmony.keys.iter().enumerate() {
        let old = change.beat;
        let key = change.key;
        if let Some(e) = draw_change(
            ui,
            old,
            row.top() + 5.0,
            format!("Key · {key}"),
            VIOLET,
            ui.id().with(("harmony-key", i)),
            &mut |beat| match beat {
                None => studio::edit_harmony(st, "Remove key", |h| {
                    h.remove(old, crate::harmony::What::Key)
                }),
                Some(beat) => studio::edit_harmony(st, "Move key", |h| {
                    if beat != old {
                        h.remove(old, crate::harmony::What::Key)?;
                    }
                    h.set_key(beat, key)
                }),
            },
        ) {
            first_error.get_or_insert(e);
        }
    }
    for (i, change) in s.harmony.chords.iter().enumerate() {
        let old = change.beat;
        let chord = change.chord;
        if let Some(e) = draw_change(
            ui,
            old,
            row.top() + 29.0,
            chord.map_or_else(|| "N.C.".to_string(), |c| c.to_string()),
            TEAL,
            ui.id().with(("harmony-chord", i)),
            &mut |beat| match beat {
                None => studio::edit_harmony(st, "Remove chord", |h| {
                    h.remove(old, crate::harmony::What::Chord)
                }),
                Some(beat) => studio::edit_harmony(st, "Move chord", |h| {
                    if beat != old {
                        h.remove(old, crate::harmony::What::Chord)?;
                    }
                    h.set_chord(beat, chord)
                }),
            },
        ) {
            first_error.get_or_insert(e);
        }
    }
    first_error
}
