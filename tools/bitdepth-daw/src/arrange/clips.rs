//! Clips in the arrangement, Ableton-style:
//!
//! * Click a clip to select it (Shift adds) and set the start marker
//!   there; click empty lane space to set the start marker.
//! * Drag a clip to move it on the grid (Alt: off the grid), also onto
//!   another audio track; a ghost shows where it lands.
//! * Drag a clip's left or right edge to trim it; drag the small handles
//!   at its top corners to fade in and out.
//! * ⌘E splits the selection at the start marker, ⌘D duplicates it,
//!   ⌘C / ⌘V copy and paste (onto the selected track at the start
//!   marker), Delete removes it.
//!
//! Drags are previewed and applied once, on release: one undo step each.

use eframe::egui::{self, pos2, Align2, Color32, CursorIcon, FontId, Rect, Sense, Shape, Stroke, Vec2};

use super::view::View;
use crate::media::Library;
use crate::session::{Clip, Kind, Track};
use crate::studio::{self, Copied, Shared, Snapshot};
use crate::theme::*;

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

#[derive(Default)]
pub struct ClipEdit {
    pub selected: Vec<u32>,
    /// A MIDI clip double-clicked this frame (the piano roll opens it).
    pub open: Option<u32>,
    drag: Option<Drag>,
    clipboard: Vec<Copied>,
}

/// Where a clip sits in a lane.
fn rect_of(c: &Clip, lane: Rect, view: &View, tempo: f64) -> Rect {
    Rect::from_x_y_ranges(view.x_of_beat(c.start)..=view.x_of_beat(c.end(tempo)), lane.top() + 2.0..=lane.bottom() - 2.0)
}

fn part_at(r: Rect, c: &Clip, p: egui::Pos2, view: &View) -> Part {
    let px_per_s = view.width / view.span as f32;
    let (fin, fout) = (r.left() + c.fade_in as f32 * px_per_s, r.right() - c.fade_out as f32 * px_per_s);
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
            let start = snap(c.start + beats).min(c.end(tempo) - 0.01).max((c.start - c.skip(tempo)).max(0.0));
            let ds = c.units(start - c.start, tempo);
            n.start = start;
            n.offset = c.offset + ds;
            n.length = c.length - ds;
        }
        Part::Right => n.length = c.units(snap(c.end(tempo) + beats) - c.start, tempo).max(0.01),
        Part::FadeIn => n.fade_in = (c.fade_in + c.units(beats, tempo)).min(c.length - c.fade_out).max(0.0),
        Part::FadeOut => n.fade_out = (c.fade_out - c.units(beats, tempo)).min(c.length - c.fade_in).max(0.0),
    }
    n
}

#[allow(clippy::too_many_arguments)]
fn paint_clip(p: &egui::Painter, r: Rect, c: &Clip, media: &Library, view: &View, col: Color32, selected: bool, ghost: bool) {
    let p = p.with_clip_rect(p.clip_rect().intersect(Rect::from_x_y_ranges(view.left..=view.left + view.width, r.y_range())));
    let alpha = if ghost { 0.5 } else { 1.0 };
    p.rect_filled(r, 3.0, col.gamma_multiply(0.16 * alpha));
    let name = Rect::from_min_size(r.min, Vec2::new(r.width(), NAME_H));
    p.rect_filled(name, egui::Rounding { nw: 3.0, ne: 3.0, sw: 0.0, se: 0.0 }, col.gamma_multiply(if selected { 0.9 } else { 0.45 } * alpha));
    // The name stays inside its clip.
    p.with_clip_rect(p.clip_rect().intersect(name.shrink2(Vec2::new(2.0, 0.0)))).text(name.left_center() + Vec2::new(5.0, 0.0), Align2::LEFT_CENTER, &c.name, FontId::proportional(10.5), if selected { GROUND } else { FG });
    if let Some(m) = media.get(&c.file) {
        let peaks = m.peaks_between(c.offset, c.length);
        let body = Rect::from_min_max(pos2(r.left(), name.bottom() + 2.0), r.max - Vec2::new(0.0, 2.0));
        let (mid, half) = (body.center().y, body.height() / 2.0);
        let top = peaks.iter().fold(0.0f32, |a, v| a.max(*v));
        // Each clip is drawn scaled to its own peak (up to 24 dB), so quiet takes still read.
        let gain = if top > 0.0 { (0.9 / top).min(16.0) } else { 1.0 };
        let w = r.width() / peaks.len().max(1) as f32;
        let px_per_s = view.width / view.span as f32;
        for (i, v) in peaks.iter().enumerate() {
            let x = r.left() + (i as f32 + 0.5) * w;
            let k = (x - r.left()) / px_per_s;
            let fade = (k / c.fade_in.max(1e-9) as f32).min((r.right() - x) / px_per_s / c.fade_out.max(1e-9) as f32).min(1.0);
            let h = (v * gain).min(1.0) * half * fade;
            p.line_segment([pos2(x, mid - h.max(0.5)), pos2(x, mid + h.max(0.5))], Stroke::new(w.max(1.0), col.gamma_multiply(alpha)));
        }
    }
    if c.file.is_empty() {
        paint_notes(&p, Rect::from_min_max(pos2(r.left(), name.bottom() + 2.0), r.max - Vec2::new(0.0, 2.0)), c, view, col.gamma_multiply(alpha));
        p.rect_stroke(r, 3.0, Stroke::new(if selected { 1.5 } else { 1.0 }, if selected { FG } else { col.gamma_multiply(0.6 * alpha) }));
        return;
    }
    // Fade curves and their handles.
    let px_per_s = view.width / view.span as f32;
    let (fin, fout) = (r.left() + c.fade_in as f32 * px_per_s, r.right() - c.fade_out as f32 * px_per_s);
    let ink = FG.gamma_multiply(0.7 * alpha);
    if c.fade_in > 0.0 {
        p.line_segment([pos2(r.left(), r.bottom()), pos2(fin, name.bottom())], Stroke::new(1.0, ink));
    }
    if c.fade_out > 0.0 {
        p.line_segment([pos2(fout, name.bottom()), pos2(r.right(), r.bottom())], Stroke::new(1.0, ink));
    }
    for x in [fin, fout] {
        // max/min, not clamp: a clip under 6 px wide (zoomed out) would make clamp panic.
        p.rect_filled(Rect::from_center_size(pos2(x.min(r.right() - 3.0).max(r.left() + 3.0), name.bottom()), Vec2::splat(5.0)), 1.0, ink);
    }
    p.rect_stroke(r, 3.0, Stroke::new(if selected { 1.5 } else { 1.0 }, if selected { FG } else { col.gamma_multiply(0.6 * alpha) }));
}

/// A MIDI clip's notes, as a small piano roll fitted to their key range.
fn paint_notes(p: &egui::Painter, body: Rect, c: &Clip, view: &View, col: Color32) {
    let (skip, span) = (c.skip(view.tempo), c.span(view.tempo));
    let shown: Vec<_> = c.notes.iter().filter(|n| n.beat + n.len > skip && n.beat < skip + span).collect();
    let (Some(lo), Some(hi)) = (shown.iter().map(|n| n.key).min(), shown.iter().map(|n| n.key).max()) else { return };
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
        p.rect_filled(r, 0.5, col.gamma_multiply(0.45 + 0.55 * n.velocity));
    }
}

impl ClipEdit {
    /// Draw and edit `t`'s clips in `lane`; returns true if it was clicked
    /// or dragged (the arrangement then drops any breakpoint selection).
    /// `rows`: every audio and MIDI track's clip lane (last frame's), for drops.
    #[allow(clippy::too_many_arguments)]
    pub fn lane(&mut self, ui: &mut egui::Ui, lane: Rect, view: &View, t: &Track, s: &Snapshot, st: &Shared, rows: &[(u32, Rect)]) -> bool {
        let tempo = s.transport.tempo;
        let col = track_color(t);
        let mut used = false;
        // Empty space: set the start marker (and select the track).
        let bg = ui.interact(lane, ui.id().with(("clip-lane", t.id)), Sense::click());
        // Double-click empty space on a MIDI lane: a new one-bar clip there, on the bar.
        if let Some(p) = bg.interact_pointer_pos().filter(|_| bg.double_clicked() && t.kind == Kind::Midi) {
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
            if r.right() < view.left || r.left() > view.left + view.width {
                continue;
            }
            let resp = ui.interact(r, ui.id().with(("clip", c.id)), Sense::click_and_drag());
            if let Some(p) = resp.hover_pos() {
                if matches!(part_at(r, c, p, view), Part::Left | Part::Right | Part::FadeIn | Part::FadeOut) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
            }
            if resp.double_clicked() && t.kind == Kind::Midi {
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
                if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
                    self.drag = Some(Drag { part: part_at(r, c, p, view), clip: c.clone(), from: p });
                }
            }
            paint_clip(ui.painter(), r, c, &s.media, view, col, self.selected.contains(&c.id), false);
            if resp.drag_stopped() {
                self.release(ui, view, s, st, rows);
            }
        }
        used
    }

    /// The drag preview, over everything (the ghost may be on another
    /// track); `rows` are the audio and MIDI tracks' clip lanes.
    pub fn overlay(&self, ui: &egui::Ui, view: &View, s: &Snapshot, rows: &[(u32, Rect)]) {
        let (Some(d), Some(p)) = (&self.drag, ui.ctx().pointer_latest_pos()) else { return };
        let free = ui.input(|i| i.modifiers.alt);
        let tempo = s.transport.tempo;
        let n = dragged(&d.clip, d.part, p.x - d.from.x, view, tempo, free);
        let row = if d.part == Part::Body { rows.iter().find(|(_, r)| r.y_range().contains(p.y)) } else { None };
        let home = rows.iter().find(|(id, _)| s.tracks.iter().any(|t| t.id == *id && t.clips.iter().any(|c| c.id == d.clip.id)));
        if let Some((_, lane)) = row.or(home) {
            let r = rect_of(&n, *lane, view, tempo);
            let painter = ui.painter().clone();
            paint_clip(&painter, r, &n, &s.media, view, AMBER, true, true);
            painter.add(Shape::dashed_line(&[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()], Stroke::new(1.0, AMBER), 4.0, 3.0));
        }
    }

    /// Apply the drag that just ended.
    fn release(&mut self, ui: &egui::Ui, view: &View, s: &Snapshot, st: &Shared, rows: &[(u32, Rect)]) {
        let (Some(d), Some(p)) = (self.drag.take(), ui.ctx().pointer_latest_pos()) else { return };
        let free = ui.input(|i| i.modifiers.alt);
        let tempo = s.transport.tempo;
        let n = dragged(&d.clip, d.part, p.x - d.from.x, view, tempo, free);
        if n == d.clip {
            return;
        }
        match d.part {
            Part::Body => {
                let to = rows.iter().find(|(_, r)| r.y_range().contains(p.y)).map(|(id, _)| *id);
                let home = s.tracks.iter().find(|t| t.clips.iter().any(|c| c.id == d.clip.id)).map(|t| t.id);
                if let Some(track) = to.or(home) {
                    studio::move_clip(st, d.clip.id, track, n.start);
                }
            }
            Part::Left | Part::Right => studio::trim_clip(st, d.clip.id, n.start, n.offset, n.length),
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
