//! Clips in the arrangement, Ableton-style:
//!
//! * Click a clip to select it (Shift adds) and set the start marker
//!   there; click empty lane space to set the start marker.
//! * Drag across empty lane space to box-select every clip the box
//!   touches, across tracks (Shift adds to the selection).
//! * Drag a clip to move it on the grid (Alt: off the grid), also onto
//!   another audio track; a ghost shows where it lands. Dragging one of
//!   several selected clips moves them all by the same beats and tracks.
//! * Drag a clip's left or right edge to trim it; drag the small handles
//!   at its top corners to fade in and out.
//! * Double-click a clip to open it below: a MIDI clip's notes, an audio
//!   clip's Transpose and Detune (a transposed clip wears a "+3 st" badge).
//! * ⌘E splits the selection at the start marker, ⌘D duplicates it,
//!   ⌘C / ⌘V copy and paste (onto the selected track at the start
//!   marker), Delete removes it.
//!
//! Drags are previewed and applied once, on release: one undo step each.

use eframe::egui::{self, pos2, Align2, Color32, CursorIcon, Rect, Sense, Shape, Stroke, Vec2};

use super::view::View;
use crate::media::{
    waveform::{Peaks, WaveWorker},
    Library,
};
use crate::session::SharedVec;
use crate::session::{Clip, Kind, Track};
use crate::studio::{self, Copied, Shared, Snapshot};
use crate::theme::*;
use std::{collections::HashMap, ops::Range};

const NAME_H: f32 = 14.0;
/// Grab distance for an edge or a fade handle, px.
const GRIP: f32 = 6.0;

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Body,
    Left,
    Right,
    FadeIn,
    FadeOut,
}

struct Drag {
    part: Part,
    clip: Clip,
    from: egui::Pos2,
}

enum ClipInteraction {
    Drag(Drag),
    Marquee { from: egui::Pos2, add: bool },
}

#[derive(Default)]
pub struct ClipEdit {
    pub selected: Vec<u32>,
    /// A clip double-clicked this frame (the clip view opens it: a MIDI
    /// clip's notes, an audio clip's pitch).
    pub open: Option<u32>,
    interaction: Option<ClipInteraction>,
    clipboard: Vec<Copied>,
    waveforms: WaveWorker,
    notes: HashMap<u32, Preview>,
    waves: HashMap<u32, WavePreview>,
}

struct WavePreview {
    peaks_ptr: usize,
    range: Range<usize>,
    body: Rect,
    visible: Rect,
    pixel: f32,
    length: f64,
    fade_in: f64,
    fade_out: f64,
    color: Color32,
    mesh: egui::Mesh,
    frame: u64,
}

struct Preview {
    notes: SharedVec<crate::session::Note>,
    offset: f64,
    length: f64,
    body: Rect,
    visible: Rect,
    tempo: f64,
    color: Color32,
    mesh: egui::Mesh,
    frame: u64,
}

/// Where a clip sits in a lane.
fn rect_of(c: &Clip, lane: Rect, view: &View, tempo: f64) -> Rect {
    Rect::from_x_y_ranges(
        view.x_of_beat(c.start)..=view.x_of_beat(c.end(tempo)),
        lane.top() + 2.0..=lane.bottom() - 2.0,
    )
}

fn part_at(r: Rect, c: &Clip, p: egui::Pos2, view: &View) -> Part {
    let px_per_s = view.width / view.span as f32;
    let (fin, fout) = (
        r.left() + c.fade_in as f32 * px_per_s,
        r.right() - c.fade_out as f32 * px_per_s,
    );
    if p.y < r.top() + NAME_H {
        if (p.x - fin).abs() <= GRIP {
            return Part::FadeIn;
        }
        if (p.x - fout).abs() <= GRIP {
            return Part::FadeOut;
        }
    }
    if p.x - r.left() <= GRIP {
        Part::Left
    } else if r.right() - p.x <= GRIP {
        Part::Right
    } else {
        Part::Body
    }
}

/// `c` changed by dragging `part` by `dx` px (snapped unless `free`).
fn dragged(c: &Clip, part: Part, dx: f32, view: &View, tempo: f64, free: bool) -> Clip {
    let beats = f64::from(dx) * view.beats_per_px();
    let snap = |b: f64| if free { b } else { view.snap(b) };
    let mut n = c.clone();
    match part {
        Part::Body => n.start = snap(c.start + beats).max(0.0),
        Part::Left => {
            // min/max, not clamp: on a clip shorter than 0.01 beat the bounds cross.
            let start = snap(c.start + beats)
                .min(c.end(tempo) - 0.01)
                .max((c.start - c.skip(tempo)).max(0.0));
            let ds = c.units(start - c.start, tempo);
            n.start = start;
            n.offset = c.offset + ds;
            n.length = c.length - ds;
        }
        Part::Right => {
            n.length = c
                .units(snap(c.end(tempo) + beats) - c.start, tempo)
                .max(0.01)
        }
        Part::FadeIn => {
            n.fade_in = (c.fade_in + c.units(beats, tempo))
                .min(c.length - c.fade_out)
                .max(0.0)
        }
        Part::FadeOut => {
            n.fade_out = (c.fade_out - c.units(beats, tempo))
                .min(c.length - c.fade_in)
                .max(0.0)
        }
    }
    n
}

/// Build a GPU-ready `egui::Mesh` of vertical waveform peak quads (at most one
/// quad per visible physical pixel) so steady-state frames submit one draw call
/// with zero CPU line tessellation.
fn wave_mesh(
    body: Rect,
    visible: Rect,
    pixel: f32,
    clip: &Clip,
    index: &Peaks,
    range: Range<usize>,
    ink: Color32,
) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let peaks = &index.base()[range.clone()];
    if !visible.is_positive() || peaks.is_empty() {
        return mesh;
    }
    let step = body.width() / peaks.len() as f32;
    let first = (((visible.left() - body.left()) / step).floor() as usize).min(peaks.len());
    let end = (((visible.right() - body.left()) / step).ceil() as usize).min(peaks.len());
    let group = ((pixel / step).ceil() as usize).max(1);

    let top = index.max(range.clone());
    let gain = if top > 0.0 {
        (0.9 / top).min(16.0)
    } else {
        1.0
    };
    let seconds_per_peak = (clip.length / peaks.len() as f64) as f32;
    let length = clip.length as f32;
    let fade_in = clip.fade_in.max(1e-9) as f32;
    let fade_out = clip.fade_out.max(1e-9) as f32;
    let has_fades = clip.fade_in > 0.0 || clip.fade_out > 0.0;
    let mid = body.center().y;
    let cols = (end - first).div_ceil(group);
    mesh.vertices.reserve(cols * 4);
    mesh.indices.reserve(cols * 6);
    for (i, samples) in peaks[first..end].chunks(group).enumerate() {
        let start = first + i * group;
        let faded = has_fades
            && ((start as f32 + 0.5) * seconds_per_peak < fade_in
                || (start as f32 + samples.len() as f32 - 0.5) * seconds_per_peak
                    > length - fade_out);
        let max = if faded {
            samples
                .iter()
                .enumerate()
                .map(|(j, v)| {
                    let t = (start as f32 + j as f32 + 0.5) * seconds_per_peak;
                    let fade = (t / fade_in).min((length - t) / fade_out).clamp(0.0, 1.0);
                    v * fade
                })
                .fold(0.0, f32::max)
        } else {
            index.max(range.start + start..range.start + start + samples.len())
        };
        let h = (max * gain * body.height() * 0.5).max(0.5);
        let width = (samples.len() as f32 * step).max(pixel);
        let x0 = body.left() + start as f32 * step;
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(x0, mid - h), pos2(x0 + width, mid + h)),
            ink,
        );
    }
    mesh
}

#[allow(clippy::too_many_arguments)]
fn paint_clip(
    p: &egui::Painter,
    r: Rect,
    c: &Clip,
    media: &Library,
    view: &View,
    col: Color32,
    selected: bool,
    ghost: bool,
    cache: Option<&mut HashMap<u32, Preview>>,
    wave_cache: Option<&mut HashMap<u32, WavePreview>>,
) {
    let p = p.with_clip_rect(p.clip_rect().intersect(Rect::from_x_y_ranges(
        view.left..=view.left + view.width,
        r.y_range(),
    )));
    if !r.intersect(p.clip_rect()).is_positive() {
        return;
    }
    let alpha = if ghost { 0.5 } else { 1.0 };
    p.rect_filled(r, 3.0, col.gamma_multiply(0.16 * alpha));
    let name = Rect::from_min_size(r.min, Vec2::new(r.width(), NAME_H));
    p.rect_filled(
        name,
        egui::Rounding {
            nw: 3.0,
            ne: 3.0,
            sw: 0.0,
            se: 0.0,
        },
        col.gamma_multiply(if selected { 0.9 } else { 0.45 } * alpha),
    );
    // The name stays inside its clip.
    let name_w = (name.width() - 9.0).max(0.0);
    crate::widgets::text_fit(
        &p.with_clip_rect(p.clip_rect().intersect(name.shrink2(Vec2::new(2.0, 0.0)))),
        name.left_center() + Vec2::new(5.0, 0.0),
        Align2::LEFT_CENTER,
        &c.name,
        sans(SMALL),
        if selected { GROUND } else { FG },
        name_w,
    );
    if let Some((m, peaks)) = media
        .get(&c.file)
        .and_then(|m| m.peaks.get().map(|w| (m, w)))
    {
        let range = m.peak_range(c.offset, c.length, peaks.base().len());
        let body = Rect::from_min_max(
            pos2(r.left(), name.bottom() + 2.0),
            r.max - Vec2::new(0.0, 2.0),
        );
        let visible = body.intersect(p.clip_rect());
        let color = col.gamma_multiply(alpha);
        if visible.is_positive() {
            // Step at 1.5 logical points (~3 physical px on Retina): crisp waveform
            // with 3x fewer GPU vertices uploaded to Metal per frame.
            let pixel = 1.5f32.max(1.0 / p.ctx().pixels_per_point());
            let mesh = if let Some(wcache) = wave_cache {
                let peaks_ptr = peaks.base().as_ptr() as usize;
                let build = || WavePreview {
                    peaks_ptr,
                    range: range.clone(),
                    body,
                    visible,
                    pixel,
                    length: c.length,
                    fade_in: c.fade_in,
                    fade_out: c.fade_out,
                    color,
                    mesh: wave_mesh(body, visible, pixel, c, peaks, range.clone(), color),
                    frame: p.ctx().frame_nr(),
                };
                let entry = wcache.entry(c.id).or_insert_with(build);
                if entry.peaks_ptr != peaks_ptr
                    || entry.range != range
                    || entry.body != body
                    || entry.visible != visible
                    || entry.pixel != pixel
                    || entry.length != c.length
                    || entry.fade_in != c.fade_in
                    || entry.fade_out != c.fade_out
                    || entry.color != color
                {
                    *entry = build();
                }
                entry.frame = p.ctx().frame_nr();
                entry.mesh.clone()
            } else {
                wave_mesh(body, visible, pixel, c, peaks, range, color)
            };
            if !mesh.is_empty() {
                p.add(Shape::mesh(mesh));
            }
        }
    }
    if c.file.is_empty() {
        let body = Rect::from_min_max(
            pos2(r.left(), name.bottom() + 2.0),
            r.max - Vec2::new(0.0, 2.0),
        );
        let visible = body.intersect(p.clip_rect());
        let color = col.gamma_multiply(alpha);
        if visible.is_positive() && !c.notes.is_empty() {
            let mesh = if let Some(cache) = cache {
                let build = || Preview {
                    notes: c.notes.clone(),
                    offset: c.offset,
                    length: c.length,
                    body,
                    visible,
                    tempo: view.tempo,
                    color,
                    mesh: note_mesh(body, visible, c, view, color),
                    frame: p.ctx().frame_nr(),
                };
                let entry = cache.entry(c.id).or_insert_with(build);
                if !entry.notes.same_version(&c.notes)
                    || entry.offset != c.offset
                    || entry.length != c.length
                    || entry.body != body
                    || entry.visible != visible
                    || entry.tempo != view.tempo
                    || entry.color != color
                {
                    *entry = build();
                }
                entry.frame = p.ctx().frame_nr();
                entry.mesh.clone()
            } else {
                note_mesh(body, visible, c, view, color)
            };
            p.add(Shape::mesh(mesh));
        }
        p.rect_stroke(
            r,
            3.0,
            Stroke::new(
                if selected { 1.5 } else { 1.0_f32 },
                if selected {
                    FG
                } else {
                    col.gamma_multiply(0.6 * alpha)
                },
            ),
        );
        return;
    }
    // Its pitch, as a badge at the name's right end (dim while rendering).
    if let Some(label) = crate::audio_clip::pitch_label(c) {
        let ready = media.contains_key(c.source().as_ref()) || !media.contains_key(&c.file);
        let text = if ready { label } else { format!("{label} …") };
        let font = mono(TINY);
        let w = p.layout_no_wrap(text.clone(), font.clone(), FG).size().x + 8.0;
        if w + 24.0 < name.width() {
            let badge = Rect::from_min_max(
                pos2(name.right() - w - 3.0, name.top() + 2.0),
                pos2(name.right() - 3.0, name.bottom() - 2.0),
            );
            p.rect_filled(badge, 2.0, GROUND.gamma_multiply(0.75 * alpha));
            p.text(
                badge.center(),
                Align2::CENTER_CENTER,
                text,
                font,
                if ready { AMBER } else { DIM },
            );
        }
    }
    // Fade curves and their handles.
    let px_per_s = view.width / view.span as f32;
    let (fin, fout) = (
        r.left() + c.fade_in as f32 * px_per_s,
        r.right() - c.fade_out as f32 * px_per_s,
    );
    let ink = FG.gamma_multiply(0.7 * alpha);
    if c.fade_in > 0.0 {
        p.line_segment(
            [pos2(r.left(), r.bottom()), pos2(fin, name.bottom())],
            Stroke::new(1.0_f32, ink),
        );
    }
    if c.fade_out > 0.0 {
        p.line_segment(
            [pos2(fout, name.bottom()), pos2(r.right(), r.bottom())],
            Stroke::new(1.0_f32, ink),
        );
    }
    for x in [fin, fout] {
        // max/min, not clamp: a clip under 6 px wide (zoomed out) would make clamp panic.
        p.rect_filled(
            Rect::from_center_size(
                pos2(x.min(r.right() - 3.0).max(r.left() + 3.0), name.bottom()),
                Vec2::splat(5.0),
            ),
            1.0,
            ink,
        );
    }
    p.rect_stroke(
        r,
        3.0,
        Stroke::new(
            if selected { 1.5 } else { 1.0_f32 },
            if selected {
                FG
            } else {
                col.gamma_multiply(0.6 * alpha)
            },
        ),
    );
}

/// A MIDI clip's notes, as a small piano roll fitted to their key range.
fn note_mesh(body: Rect, visible: Rect, c: &Clip, view: &View, col: Color32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    let (skip, span) = (c.skip(view.tempo), c.span(view.tempo));
    let shown = c
        .notes
        .iter()
        .filter(|n| n.beat + n.len > skip && n.beat < skip + span);
    let Some((lo, hi)) = shown
        .clone()
        .map(|n| (n.key, n.key))
        .reduce(|(lo, hi), (k, _)| (lo.min(k), hi.max(k)))
    else {
        return mesh;
    };
    // At least an octave tall, so a few notes do not fill the clip.
    let (lo, hi) = (lo.min(hi.saturating_sub(11)), hi.max(lo.saturating_add(11)));
    let rows = f32::from(hi - lo + 1);
    let h = (body.height() / rows).clamp(1.0, 6.0);
    let top = body.center().y - h * rows / 2.0;
    for n in shown {
        let a = view.x_of_beat(c.start + (n.beat - skip).max(0.0));
        let b = view.x_of_beat(c.start + (n.beat + n.len - skip).min(span));
        let y = top + f32::from(hi - n.key) * h;
        let r = Rect::from_min_max(pos2(a, y), pos2(b.max(a + 1.5), y + (h - 0.5).max(1.0)));
        let rect = r.intersect(visible);
        if rect.is_positive() {
            mesh.add_colored_rect(rect, col.gamma_multiply(0.45 + 0.55 * n.velocity));
        }
    }
    mesh
}

impl ClipEdit {
    pub fn dragging_track(&self, t: &Track) -> bool {
        matches!(&self.interaction, Some(ClipInteraction::Drag(d)) if t.clips.iter().any(|c| c.id == d.clip.id))
    }

    pub fn finish_frame(&mut self, ctx: &egui::Context) {
        self.waveforms.update(ctx);
        let nr = ctx.frame_nr();
        self.notes.retain(|_, entry| entry.frame == nr);
        self.waves.retain(|_, entry| entry.frame == nr);
    }
    /// Draw and edit `t`'s clips in `lane`; returns true if it was clicked
    /// or dragged (the arrangement then drops any breakpoint selection).
    /// Drops are applied in [`overlay`](Self::overlay), every frame.
    pub fn lane(
        &mut self,
        ui: &mut egui::Ui,
        lane: Rect,
        view: &View,
        t: &Track,
        s: &Snapshot,
        st: &Shared,
    ) -> bool {
        let tempo = s.transport.tempo;
        let col = track_color(t);
        let mut used = false;
        // Empty space: set the start marker (and select the track).
        let bg = ui.interact(
            lane,
            ui.id().with(("clip-lane", t.id)),
            Sense::click_and_drag(),
        );
        if bg.drag_started() {
            if let Some(p) = ui
                .input(|i| i.pointer.press_origin())
                .or(bg.interact_pointer_pos())
            {
                self.interaction = Some(ClipInteraction::Marquee {
                    from: p,
                    add: ui.input(|i| i.modifiers.shift),
                });
                used = true;
            }
        }
        // Double-click empty space on a MIDI lane: a new one-bar clip there, on the bar.
        if let Some(p) = bg
            .interact_pointer_pos()
            .filter(|_| bg.double_clicked() && t.kind == Kind::Midi)
        {
            let bar = f64::from(s.transport.num) * 4.0 / f64::from(s.transport.den);
            let at = (view.beat_of_x(p.x) / bar).floor() * bar;
            if let Ok(id) = studio::add_midi_clip(st, t.id, at.max(0.0), bar, Vec::new()) {
                self.open = Some(id);
            }
        }
        if let Some(p) = bg.interact_pointer_pos().filter(|_| bg.clicked()) {
            studio::set_start(st, view.snap(view.beat_of_x(p.x)));
            studio::select(st, t.id);
            self.selected.clear();
            used = true;
        }
        for c in &t.clips {
            let r = rect_of(c, lane, view, tempo);
            // Warm the next quarter viewport in playback direction after visible waveforms.
            let visible = r.right() >= view.left && r.left() <= view.left + view.width;
            if (visible
                || (r.left() > view.left + view.width && r.left() < view.left + view.width * 1.25))
                && !c.file.is_empty()
            {
                if let Some(media) = s.media.get(&c.file) {
                    self.waveforms.want(media, visible);
                }
            }
            if r.right() < view.left || r.left() > view.left + view.width {
                continue;
            }
            let resp = ui.interact(r, ui.id().with(("clip", c.id)), Sense::click_and_drag());
            if let Some(p) = resp.hover_pos() {
                if matches!(
                    part_at(r, c, p, view),
                    Part::Left | Part::Right | Part::FadeIn | Part::FadeOut
                ) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
            }
            // Double-click opens the clip view: notes, or an audio clip's pitch.
            if resp.double_clicked() {
                self.open = Some(c.id);
            }
            if resp.clicked() || resp.drag_started() {
                used = true;
                studio::select(st, t.id);
                // A click also sets the start marker there, so ⌘E splits where you clicked.
                if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
                    studio::set_start(st, view.snap(view.beat_of_x(p.x)));
                }
                let shift = ui.input(|i| i.modifiers.shift);
                if shift && resp.clicked() {
                    if let Some(i) = self.selected.iter().position(|id| *id == c.id) {
                        self.selected.remove(i);
                    } else {
                        self.selected.push(c.id);
                    }
                } else if !self.selected.contains(&c.id) {
                    self.selected = vec![c.id];
                }
            }
            if resp.drag_started() {
                // Where the button went down: a drag only starts after the
                // pointer has moved a few pixels, which may be off an edge.
                if let Some(p) = ui
                    .input(|i| i.pointer.press_origin())
                    .or(resp.interact_pointer_pos())
                {
                    self.interaction = Some(ClipInteraction::Drag(Drag {
                        part: part_at(r, c, p, view),
                        clip: c.clone(),
                        from: p,
                    }));
                }
            }
            paint_clip(
                ui.painter(),
                r,
                c,
                &s.media,
                view,
                col,
                self.selected.contains(&c.id),
                false,
                Some(&mut self.notes),
                Some(&mut self.waves),
            );
        }
        used
    }

    /// The drag preview and the box selection, over everything (the
    /// ghost may be on another track); `rows` are the audio and MIDI
    /// tracks' clip lanes.
    pub fn overlay(
        &mut self,
        ui: &egui::Ui,
        view: &View,
        s: &Snapshot,
        st: &Shared,
        rows: &[(u32, Rect)],
    ) {
        self.marquee(ui, view, s, rows);
        // A clip drag's whole life is decided here, every frame: it ends on
        // any release (the clip may have scrolled out of view, where its
        // own widget no longer exists), and it is dropped on Escape or when
        // its clip was deleted or changed underneath it (undo, the API) —
        // never applied from a stale copy.
        if let Some(ClipInteraction::Drag(d)) = &self.interaction {
            let current = s
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .find(|c| c.id == d.clip.id);
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) || current != Some(&d.clip) {
                self.interaction = None;
                return;
            }
            if ui.input(|i| i.pointer.any_released()) {
                self.release(ui, view, s, st, rows);
                return;
            }
        }
        let (Some(ClipInteraction::Drag(d)), Some(p)) =
            (&self.interaction, ui.ctx().pointer_latest_pos())
        else {
            return;
        };
        let free = ui.input(|i| i.modifiers.alt);
        let tempo = s.transport.tempo;
        let n = dragged(&d.clip, d.part, p.x - d.from.x, view, tempo, free);
        let painter = ui.painter().clone();
        let ghost = |c: &Clip, lane: Rect| {
            let r = rect_of(c, lane, view, tempo);
            paint_clip(
                &painter, r, c, &s.media, view, AMBER, true, true, None, None,
            );
            painter.add(Shape::dashed_line(
                &[
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                    r.left_top(),
                ],
                Stroke::new(1.0_f32, AMBER),
                4.0,
                3.0,
            ));
        };
        if let Some(moves) = self.group(d, &n, p, s, rows) {
            for (_, track, start, c) in moves {
                if let Some((_, lane)) = rows.iter().find(|(id, _)| *id == track) {
                    ghost(&Clip { start, ..c }, *lane);
                }
            }
            return;
        }
        let row = if d.part == Part::Body {
            rows.iter().find(|(_, r)| r.y_range().contains(p.y))
        } else {
            None
        };
        let home = rows.iter().find(|(id, _)| {
            s.tracks
                .iter()
                .any(|t| t.id == *id && t.clips.iter().any(|c| c.id == d.clip.id))
        });
        if let Some((_, lane)) = row.or(home) {
            ghost(&n, *lane);
        }
    }

    /// Draw the box selection while it is dragged; on release, select the
    /// clips it touches.
    fn marquee(&mut self, ui: &egui::Ui, view: &View, s: &Snapshot, rows: &[(u32, Rect)]) {
        let Some(ClipInteraction::Marquee { from, add }) = self.interaction else {
            return;
        };
        let Some(p) = ui.ctx().pointer_latest_pos() else {
            return;
        };
        let area = Rect::from_two_pos(from, p);
        let painter = ui.painter();
        painter.rect_filled(area, 0.0, AMBER.gamma_multiply(0.08));
        painter.rect_stroke(area, 0.0, Stroke::new(1.0_f32, AMBER.gamma_multiply(0.8)));
        if ui.input(|i| i.pointer.primary_down()) {
            return;
        }
        self.interaction = None;
        let tempo = s.transport.tempo;
        let hit: Vec<u32> = rows
            .iter()
            .filter(|(_, lane)| lane.y_range().intersects(area.y_range()))
            .filter_map(|(id, lane)| s.tracks.iter().find(|t| t.id == *id).map(|t| (t, *lane)))
            .flat_map(|(t, lane)| {
                t.clips
                    .iter()
                    .filter(move |c| rect_of(c, lane, view, tempo).intersects(area))
                    .map(|c| c.id)
            })
            .collect();
        if !add {
            self.selected.clear();
        }
        for id in hit {
            if !self.selected.contains(&id) {
                self.selected.push(id);
            }
        }
    }

    /// Where every selected clip lands when the drag `d` (now `n`, pointer
    /// at `p`) moves a group: the same beats and the same number of rows.
    /// None when the drag moves a single clip.
    fn group(
        &self,
        d: &Drag,
        n: &Clip,
        p: egui::Pos2,
        s: &Snapshot,
        rows: &[(u32, Rect)],
    ) -> Option<Vec<(u32, u32, f64, Clip)>> {
        if d.part != Part::Body || self.selected.len() < 2 || !self.selected.contains(&d.clip.id) {
            return None;
        }
        let row_of = |id: u32| {
            s.tracks
                .iter()
                .find(|t| t.clips.iter().any(|c| c.id == id))
                .and_then(|t| rows.iter().position(|(r, _)| *r == t.id))
        };
        let home = row_of(d.clip.id)?;
        let to = rows
            .iter()
            .position(|(_, r)| r.y_range().contains(p.y))
            .unwrap_or(home);
        let shift = to as isize - home as isize;
        let clips: Vec<(&Track, &Clip)> = s
            .tracks
            .iter()
            .flat_map(|t| {
                t.clips
                    .iter()
                    .filter(|c| self.selected.contains(&c.id))
                    .map(move |c| (t, c))
            })
            .collect();
        // Keep the group's shape at the session start: no clip before beat 0.
        let earliest = clips.iter().map(|(_, c)| c.start).fold(f64::MAX, f64::min);
        let delta = (n.start - d.clip.start).max(-earliest);
        Some(
            clips
                .into_iter()
                .map(|(t, c)| {
                    let track = row_of(c.id)
                        .map(|r| r as isize + shift)
                        .and_then(|r| usize::try_from(r).ok())
                        .and_then(|r| rows.get(r))
                        .map(|(id, _)| *id)
                        .filter(|id| {
                            s.tracks
                                .iter()
                                .any(|x| x.id == *id && x.kind == t.kind && x.frozen.is_none())
                        })
                        .unwrap_or(t.id);
                    (c.id, track, c.start + delta, c.clone())
                })
                .collect(),
        )
    }

    /// Apply the drag that just ended.
    fn release(
        &mut self,
        ui: &egui::Ui,
        view: &View,
        s: &Snapshot,
        st: &Shared,
        rows: &[(u32, Rect)],
    ) {
        let Some(ClipInteraction::Drag(d)) = (match self.interaction.as_ref() {
            Some(ClipInteraction::Drag(_)) => self.interaction.take(),
            _ => None,
        }) else {
            return;
        };
        let Some(p) = ui.ctx().pointer_latest_pos() else {
            return;
        };
        let free = ui.input(|i| i.modifiers.alt);
        let tempo = s.transport.tempo;
        let n = dragged(&d.clip, d.part, p.x - d.from.x, view, tempo, free);
        if n == d.clip {
            return;
        }
        if let Some(moves) = self.group(&d, &n, p, s, rows) {
            studio::move_clips(
                st,
                &moves
                    .into_iter()
                    .map(|(id, track, start, _)| (id, track, start))
                    .collect::<Vec<_>>(),
            );
            return;
        }
        match d.part {
            Part::Body => {
                let to = rows
                    .iter()
                    .find(|(_, r)| r.y_range().contains(p.y))
                    .map(|(id, _)| *id);
                let home = s
                    .tracks
                    .iter()
                    .find(|t| t.clips.iter().any(|c| c.id == d.clip.id))
                    .map(|t| t.id);
                if let Some(track) = to.or(home) {
                    studio::move_clip(st, d.clip.id, track, n.start);
                }
            }
            Part::Left | Part::Right => {
                studio::trim_clip(st, d.clip.id, n.start, n.offset, n.length)
            }
            Part::FadeIn | Part::FadeOut => studio::set_fades(st, d.clip.id, n.fade_in, n.fade_out),
        }
    }

    pub fn split(&self, st: &Shared, s: &Snapshot) {
        studio::split(st, &self.selected, s.transport.start);
    }

    pub fn duplicate(&mut self, st: &Shared) {
        self.selected = studio::duplicate(st, &self.selected);
    }

    pub fn delete(&mut self, st: &Shared) {
        studio::delete_clips(st, &std::mem::take(&mut self.selected));
    }

    pub fn copy(&mut self, st: &Shared) {
        if !self.selected.is_empty() {
            self.clipboard = studio::copy(st, &self.selected);
        }
    }

    /// Paste onto the selected track at the start marker.
    pub fn paste(&mut self, st: &Shared, s: &Snapshot) {
        if let Some(track) = s.selected {
            self.selected = studio::paste(st, &self.clipboard, track, s.transport.start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Transport;

    fn short_take() -> Clip {
        Clip {
            id: 1,
            name: "Pick".into(),
            file: "pick.wav".into(),
            start: 0.0,
            offset: 0.0,
            length: 0.01,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        }
    }

    #[test]
    fn fit_to_a_long_session_paints_a_subpixel_audio_clip() {
        let ctx = egui::Context::default();
        let transport = Transport::default();
        let view = View::new(30.0, 850.0, 0.0, 2200.0, &transport);
        let clip = short_take();
        let lane = Rect::from_min_size(pos2(view.left, 20.0), Vec2::new(view.width, 40.0));
        let r = rect_of(&clip, lane, &view, transport.tempo);
        assert!(r.width() < 1.0);
        let frame = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_clip(
                    ui.painter(),
                    r,
                    &clip,
                    &Library::new(),
                    &view,
                    AMBER,
                    false,
                    false,
                    None,
                    None,
                );
            });
        });
        assert!(!frame.shapes.is_empty());
    }

    #[test]
    fn same_count_note_edit_invalidates_visible_preview() {
        use crate::session::Note;
        let ctx = egui::Context::default();
        let view = View::new(0.0, 400.0, 0.0, 4.0, &Transport::default());
        // A MIDI clip's length is in beats: two, so the note at beat 1 shows.
        let mut clip = Clip {
            file: String::new(),
            length: 2.0,
            ..short_take()
        };
        clip.notes.push(Note {
            beat: 1.0,
            len: 0.5,
            key: 60,
            velocity: 0.9,
            ..Default::default()
        });
        let area = Rect::from_min_size(pos2(30.0, 20.0), Vec2::new(110.0, 54.0));
        let mut cache = HashMap::new();
        let mut render = |clip: &Clip| {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    paint_clip(
                        ui.painter(),
                        area,
                        clip,
                        &Library::new(),
                        &view,
                        AMBER,
                        false,
                        false,
                        Some(&mut cache),
                        None,
                    );
                });
            });
            cache[&clip.id].mesh.vertices[0].color
        };
        let loud = render(&clip);
        assert_eq!(loud, render(&clip));
        clip.notes[0].velocity = 0.2;
        assert_ne!(loud, render(&clip));
    }

    #[test]
    fn waveform_work_is_limited_to_visible_pixels_and_keeps_an_isolated_peak() {
        let body = Rect::from_min_size(pos2(0.0, 10.0), Vec2::new(100.0, 40.0));
        let viewport = Rect::from_x_y_ranges(20.0..=30.0, body.y_range());
        let mut peaks = vec![0.0; 100_000];
        peaks[25_713] = 1.0;
        let peaks = Peaks::new(peaks);
        let mesh = wave_mesh(
            body,
            viewport.intersect(body),
            1.0,
            &short_take(),
            &peaks,
            0..peaks.base().len(),
            AMBER,
        );
        let quads = mesh.indices.len() / 6;
        assert!(quads > 0 && quads <= 11, "got {quads} quads");
        assert!(mesh
            .vertices
            .iter()
            .all(|v| v.pos.x >= viewport.left() - 1.0 && v.pos.x <= viewport.right() + 1.0));
        let max_h = mesh
            .vertices
            .chunks_exact(4)
            .map(|q| (q[2].pos.y - q[0].pos.y).abs())
            .fold(0.0, f32::max);
        assert!(max_h > 30.0, "expected tall peak, got {max_h}");
        let offscreen = wave_mesh(
            body.translate(Vec2::new(0.0, 100.0)),
            viewport.intersect(body.translate(Vec2::new(0.0, 100.0))),
            1.0,
            &short_take(),
            &peaks,
            0..peaks.base().len(),
            AMBER,
        );
        assert!(offscreen.vertices.is_empty());
    }

    #[test]
    fn dragging_a_tiny_take_keeps_trim_and_fade_bounds_ordered() {
        let c = short_take();
        let view = View::new(0.0, 100.0, 0.0, 10.0, &Transport::default());
        let trim = dragged(&c, Part::Left, 50.0, &view, 30.0, true);
        assert_eq!(trim, c);
        let overlapping_fades = Clip { fade_out: 0.5, ..c };
        let changed = dragged(&overlapping_fades, Part::FadeIn, 2.0, &view, 120.0, true);
        assert_eq!(changed.fade_in, 0.0);
    }
}
