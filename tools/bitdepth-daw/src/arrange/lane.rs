//! An automation lane: the envelope of one parameter drawn over the
//! timeline, and its editing, Ableton-style.
//!
//! * Click empty space to add a breakpoint (on the grid; hold Alt for
//!   anywhere), or drag from it to place one.
//! * Drag a breakpoint to move it (between its neighbours); Shift for
//!   fine value changes, Alt to leave the grid.
//! * Alt-drag a segment to bend it into a curve.
//! * Double-click a breakpoint to delete it; Shift-click or ⌘-drag a box
//!   selects several; Delete removes them, ⌘C / ⌘V copy and paste them
//!   (at the start marker).
//! * Draw mode (the pencil, or B): drag to paint a step per grid cell.
//!
//! Every edit replaces the envelope in the studio, which saves it and
//! hands it to the engine.

use eframe::egui::{self, pos2, Align2, Rect, Sense, Shape, Stroke};

use super::view::View;
use crate::automation::{Bp, Envelope, Param};
use crate::session::Track;
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;
use crate::widgets::rule;

const PAD: f32 = 6.0;
/// Pick distance for a breakpoint, px.
const HIT: f32 = 6.0;

enum Drag {
    /// Moving breakpoint `index`; Shift scales value moves from where it began.
    Point {
        index: usize,
        from_value: f32,
        from_y: f32,
    },
    /// Bending the segment after breakpoint `seg`.
    Bend {
        seg: usize,
        from_curve: f32,
        from_y: f32,
    },
    /// Painting steps (draw mode).
    Draw,
    /// Selecting breakpoints inside a box (⌘-drag from empty space).
    Marquee { from: egui::Pos2 },
}

/// Editing state shared by every lane: which lane has focus, its
/// selected breakpoints, and the drag in progress.
#[derive(Default)]
pub struct LaneEdit {
    focus: Option<(u32, Param)>,
    selected: Vec<usize>,
    drag: Option<Drag>,
    /// Copied breakpoints, beats from the first.
    clipboard: Vec<Bp>,
}

fn y_of(rect: Rect, v: f32) -> f32 {
    rect.bottom() - PAD - v * (rect.height() - 2.0 * PAD)
}

fn value_of(rect: Rect, y: f32) -> f32 {
    ((rect.bottom() - PAD - y) / (rect.height() - 2.0 * PAD)).clamp(0.0, 1.0)
}

impl LaneEdit {
    #[allow(clippy::too_many_arguments)]
    /// Draw and edit one lane; returns true if it was clicked or dragged
    /// (the arrangement then drops any clip selection).
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        view: &View,
        t: &Track,
        param: Param,
        draw_mode: bool,
        st: &Shared,
    ) -> bool {
        let env = t
            .envelope(param)
            .cloned()
            .unwrap_or_else(|| Envelope::new(param));
        let mut pts = env.points.clone();
        let key = (t.id, param);
        // A drag ends on any release (its lane may have scrolled away, where
        // its own widget no longer reports one) or Escape; a selection never
        // names breakpoints the envelope no longer has (an undo, the API).
        if self.drag.is_some()
            && ui.input(|i| i.pointer.any_released() || i.key_pressed(egui::Key::Escape))
        {
            self.drag = None;
        }
        if self.focus == Some(key) {
            self.selected.retain(|&i| i < pts.len());
        }
        let resp = ui.interact(
            rect,
            ui.id().with(("lane", t.id, param)),
            Sense::click_and_drag(),
        );
        // A drag starts where the button went down (egui reports it a few
        // pixels later, which may be off a breakpoint).
        let pointer = if resp.drag_started() {
            ui.input(|i| i.pointer.press_origin())
        } else {
            None
        }
        .or(resp.interact_pointer_pos())
        .or(resp.hover_pos());
        let hit = |pts: &[Bp], p: egui::Pos2| -> Option<usize> {
            pts.iter()
                .enumerate()
                .map(|(i, b)| {
                    (
                        i,
                        (pos2(view.x_of_beat(b.beat), y_of(rect, b.value)) - p).length(),
                    )
                })
                .filter(|(_, d)| *d <= HIT)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };
        let (shift, alt, cmd) =
            ui.input(|i| (i.modifiers.shift, i.modifiers.alt, i.modifiers.command));
        let mut changed = false;
        let used = resp.drag_started() || resp.clicked() || resp.double_clicked();

        if (resp.drag_started() || resp.clicked() || resp.double_clicked())
            && self.focus != Some(key)
        {
            self.focus = Some(key);
            self.selected.clear();
        }
        if let Some(p) = pointer {
            let beat = view.beat_of_x(p.x);
            let placed = if alt { beat } else { view.snap(beat) };
            if resp.double_clicked() {
                if let Some(i) = hit(&pts, p) {
                    pts.remove(i);
                    self.selected.clear();
                    changed = true;
                }
            } else if resp.drag_started() || resp.clicked() {
                if draw_mode {
                    paint_step(&mut pts, view, beat, value_of(rect, p.y));
                    changed = true;
                    self.drag = resp.drag_started().then_some(Drag::Draw);
                } else if let Some(i) = hit(&pts, p) {
                    if shift {
                        if let Some(at) = self.selected.iter().position(|s| *s == i) {
                            self.selected.remove(at);
                        } else {
                            self.selected.push(i);
                        }
                    } else if !self.selected.contains(&i) {
                        self.selected = vec![i];
                    }
                    self.drag = resp.drag_started().then_some(Drag::Point {
                        index: i,
                        from_value: pts[i].value,
                        from_y: p.y,
                    });
                } else if cmd && resp.drag_started() {
                    self.drag = Some(Drag::Marquee { from: p });
                } else if alt && resp.drag_started() && segment_at(&pts, beat).is_some() {
                    let seg = segment_at(&pts, beat).unwrap_or(0);
                    self.drag = Some(Drag::Bend {
                        seg,
                        from_curve: pts[seg].curve,
                        from_y: p.y,
                    });
                } else {
                    let value = value_of(rect, p.y);
                    let at = pts.partition_point(|b| b.beat <= placed);
                    pts.insert(
                        at,
                        Bp {
                            beat: placed,
                            value,
                            curve: 0.0,
                        },
                    );
                    self.selected = vec![at];
                    self.drag = resp.drag_started().then_some(Drag::Point {
                        index: at,
                        from_value: value,
                        from_y: p.y,
                    });
                    changed = true;
                }
            } else if resp.dragged() {
                match self.drag {
                    Some(Drag::Point {
                        index,
                        from_value,
                        from_y,
                    }) if index < pts.len() => {
                        let lo = if index > 0 { pts[index - 1].beat } else { 0.0 };
                        let hi = pts.get(index + 1).map_or(f64::MAX, |b| b.beat);
                        pts[index].beat = placed.clamp(lo, hi);
                        pts[index].value = if shift {
                            (from_value + (from_y - p.y) / (rect.height() - 2.0 * PAD) * 0.1)
                                .clamp(0.0, 1.0)
                        } else {
                            value_of(rect, p.y)
                        };
                        changed = true;
                    }
                    Some(Drag::Bend {
                        seg,
                        from_curve,
                        from_y,
                    }) if seg + 1 < pts.len() => {
                        // Dragging up bows the segment up, whichever way it runs.
                        let rising = pts[seg + 1].value >= pts[seg].value;
                        let dy = (from_y - p.y) / 60.0;
                        pts[seg].curve =
                            (from_curve + if rising { -dy } else { dy }).clamp(-1.0, 1.0);
                        changed = true;
                    }
                    Some(Drag::Draw) => {
                        paint_step(&mut pts, view, beat, value_of(rect, p.y));
                        changed = true;
                    }
                    Some(Drag::Marquee { from }) => {
                        let area = Rect::from_two_pos(from, p);
                        self.selected = pts
                            .iter()
                            .enumerate()
                            .filter(|(_, b)| {
                                area.contains(pos2(view.x_of_beat(b.beat), y_of(rect, b.value)))
                            })
                            .map(|(i, _)| i)
                            .collect();
                    }
                    _ => {}
                }
            }
        }
        if changed {
            // A drag is one undo step; a click is its own.
            let gesture = self
                .drag
                .is_some()
                .then(|| studio::gesture((t.id, param, "lane")));
            let _ = studio::set_envelope(st, t.id, param, pts.clone(), gesture);
        }
        let marquee = match (&self.drag, pointer) {
            (Some(Drag::Marquee { from }), Some(p)) => Some(Rect::from_two_pos(*from, p)),
            _ => None,
        };
        if resp.drag_stopped() {
            self.drag = None;
        }
        self.paint(
            ui,
            rect,
            view,
            t,
            param,
            &Envelope { points: pts, ..env },
            pointer,
        );
        if let Some(m) = marquee {
            ui.painter_at(rect)
                .rect_stroke(m, 0.0, Stroke::new(1.0_f32, FG.gamma_multiply(0.6)));
        }
        used
    }

    /// Drop the lane focus and its selection (a clip was clicked).
    pub fn blur(&mut self) {
        self.focus = None;
        self.selected.clear();
    }

    pub fn has_selection(&self) -> bool {
        self.focus.is_some() && !self.selected.is_empty()
    }

    /// The focused lane's breakpoints, from the session.
    fn focused(&self, s: &Snapshot) -> Option<(u32, Param, Vec<Bp>)> {
        let (track, param) = self.focus?;
        let t = s.tracks.iter().find(|t| t.id == track)?;
        Some((
            track,
            param,
            t.envelope(param)
                .map(|e| e.points.clone())
                .unwrap_or_default(),
        ))
    }

    /// Delete the selected breakpoints.
    pub fn delete(&mut self, st: &Shared, s: &Snapshot) {
        let Some((track, param, mut pts)) = self.focused(s) else {
            return;
        };
        let mut sel = std::mem::take(&mut self.selected);
        sel.sort_unstable();
        sel.dedup();
        let n = pts.len();
        for i in sel.into_iter().rev().filter(|i| *i < n) {
            pts.remove(i);
        }
        let _ = studio::set_envelope(st, track, param, pts, None);
    }

    /// Copy the selected breakpoints.
    pub fn copy(&mut self, s: &Snapshot) {
        let Some((_, _, pts)) = self.focused(s) else {
            return;
        };
        let picked: Vec<Bp> = self
            .selected
            .iter()
            .filter_map(|i| pts.get(*i).copied())
            .collect();
        if let Some(first) = picked.iter().map(|b| b.beat).reduce(f64::min) {
            self.clipboard = picked
                .into_iter()
                .map(|b| Bp {
                    beat: b.beat - first,
                    ..b
                })
                .collect();
            self.clipboard.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        }
    }

    /// Paste copied breakpoints into the focused lane at the start marker,
    /// replacing what was there over their span.
    pub fn paste(&mut self, st: &Shared, s: &Snapshot) {
        let Some((track, param, pts)) = self.focused(s) else {
            return;
        };
        let Some(span) = self.clipboard.last().map(|b| b.beat) else {
            return;
        };
        let at = s.transport.start;
        let mut out: Vec<Bp> = pts
            .into_iter()
            .filter(|b| b.beat < at || b.beat > at + span)
            .collect();
        out.extend(self.clipboard.iter().map(|b| Bp {
            beat: b.beat + at,
            ..*b
        }));
        out.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        self.selected.clear();
        let _ = studio::set_envelope(st, track, param, out, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        ui: &egui::Ui,
        rect: Rect,
        view: &View,
        t: &Track,
        param: Param,
        env: &Envelope,
        pointer: Option<egui::Pos2>,
    ) {
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, RAISE.gamma_multiply(0.35));
        rule(&p, rect.left_bottom(), rect.right_bottom());
        let col = if env.enabled { RED } else { DIM };
        if env.points.is_empty() {
            // No automation yet: the parameter's value, dashed.
            let y = y_of(rect, t.manual(param));
            p.extend(Shape::dashed_line(
                &[pos2(rect.left(), y), pos2(rect.right(), y)],
                Stroke::new(1.0_f32, DIM),
                4.0,
                4.0,
            ));
            return;
        }
        let line: Vec<egui::Pos2> = (0..=(rect.width() / 2.0) as usize)
            .map(|k| {
                let x = rect.left() + k as f32 * 2.0;
                pos2(
                    x,
                    y_of(rect, env.value_at(view.beat_of_x(x)).unwrap_or(0.0)),
                )
            })
            .collect();
        p.add(Shape::line(line, Stroke::new(1.5_f32, col)));
        let focused = self.focus == Some((t.id, param));
        for (i, b) in env.points.iter().enumerate() {
            let c = pos2(view.x_of_beat(b.beat), y_of(rect, b.value));
            if focused && self.selected.contains(&i) {
                p.circle_filled(c, 4.0, FG);
            } else {
                p.circle_filled(c, 3.5, GROUND);
                p.circle_stroke(c, 3.5, Stroke::new(1.5_f32, col));
            }
        }
        // While editing, the value under the pointer.
        if let (Some(pt), true) = (pointer, self.drag.is_some() && focused) {
            let v = env.value_at(view.beat_of_x(pt.x)).unwrap_or(0.0);
            p.text(
                pt + egui::vec2(10.0, -10.0),
                Align2::LEFT_BOTTOM,
                param.display(v),
                mono(SMALL),
                FG,
            );
        }
    }
}

/// The segment (index of its first breakpoint) spanning `beat`.
fn segment_at(pts: &[Bp], beat: f64) -> Option<usize> {
    let i = pts.partition_point(|b| b.beat <= beat);
    (i > 0 && i < pts.len()).then(|| i - 1)
}

/// Draw mode: set the grid cell under `beat` to a flat step at `value`,
/// keeping the levels on both sides (as steps at the cell edges).
fn paint_step(pts: &mut Vec<Bp>, view: &View, beat: f64, value: f32) {
    let (c0, c1) = view.cell(beat);
    let before = Envelope {
        param: Param::Volume,
        points: pts.clone(),
        enabled: true,
    };
    let has_left = pts.iter().any(|b| b.beat < c0);
    let has_right = pts.iter().any(|b| b.beat > c1);
    let left = before.value_at(c0 - 1e-9);
    let right = pts
        .iter()
        .find(|b| b.beat > c1)
        .map(|_| before.value_at(c1 + 1e-9));
    let mut out: Vec<Bp> = pts.iter().copied().filter(|b| b.beat < c0).collect();
    if has_left {
        if let Some(v) = left {
            out.push(Bp {
                beat: c0,
                value: v,
                curve: 0.0,
            });
        }
    }
    out.push(Bp {
        beat: c0,
        value,
        curve: 0.0,
    });
    out.push(Bp {
        beat: c1,
        value,
        curve: 0.0,
    });
    if has_right {
        if let Some(Some(v)) = right {
            out.push(Bp {
                beat: c1,
                value: v,
                curve: 0.0,
            });
        }
    }
    out.extend(pts.iter().copied().filter(|b| b.beat > c1));
    *pts = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View {
            left: 0.0,
            width: 100.0,
            start: 0.0,
            span: 8.0,
            tempo: 120.0,
            grid: 1.0,
        }
    }

    #[test]
    fn painting_a_step_keeps_the_neighbours_level() {
        let mut pts = vec![
            Bp {
                beat: 0.0,
                value: 0.5,
                curve: 0.0,
            },
            Bp {
                beat: 8.0,
                value: 0.5,
                curve: 0.0,
            },
        ];
        paint_step(&mut pts, &view(), 2.4, 0.9);
        let e = Envelope {
            param: Param::Volume,
            points: pts,
            enabled: true,
        };
        assert_eq!(e.value_at(1.5), Some(0.5));
        assert_eq!(e.value_at(2.5), Some(0.9));
        assert_eq!(e.value_at(3.5), Some(0.5));
    }

    #[test]
    fn segments_are_found_between_points() {
        let pts = vec![
            Bp {
                beat: 0.0,
                value: 0.0,
                curve: 0.0,
            },
            Bp {
                beat: 4.0,
                value: 1.0,
                curve: 0.0,
            },
        ];
        assert_eq!(segment_at(&pts, 2.0), Some(0));
        assert_eq!(segment_at(&pts, 5.0), None);
    }
}
