//! The piano roll: a MIDI clip's notes, edited in the bottom panel (as
//! Ableton's clip view). Keys run down the left; the clip's window of its
//! source runs across, fitted to the width, on the session's grid.
//!
//! Click empty space to add a note one grid step long; drag a note to
//! move it (time on the grid, pitch by rows), drag its right edge to
//! change its length; double-click or Delete removes. Edits apply on
//! release, as one undo step. A recorded sustain pedal shows as a bar
//! along the foot of the notes (not editable yet).

use eframe::egui::{self, pos2, Align2, CursorIcon, FontId, Rect, Sense, Stroke, Vec2};

use crate::keys::{Command, Keymap};
use crate::session::{Clip, Note, SharedVec, Track, Transport};
use crate::studio::{self, Shared, Snapshot};
use crate::theme::*;

const HEAD: f32 = 24.0;
const KEYS_W: f32 = 46.0;
const ROW: f32 = 11.0;
/// The right-edge grab width, px.
const EDGE: f32 = 6.0;
/// The velocity lane under the notes.
const VEL_H: f32 = 56.0;
const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

fn black(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Move,
    Length,
}

struct Drag {
    index: usize,
    grab: Grab,
    from: egui::Pos2,
    start: Note,
}

#[derive(Default)]
pub struct PianoRoll {
    /// The clip shown.
    pub clip: Option<u32>,
    /// The key at the top edge (scrolls).
    top: Option<f32>,
    /// Notes being edited (a working copy while dragging), and which are selected.
    work: Option<SharedVec<Note>>,
    selected: Vec<usize>,
    drag: Option<Drag>,
}

impl PianoRoll {
    /// Delete the selected notes (the window's Delete, ⌫), if any are:
    /// then the key belongs to the notes, not to the arrangement's
    /// selected clip — the clip being edited is usually selected too.
    pub fn delete_selection(&mut self, st: &Shared, s: &Snapshot) -> bool {
        let Some((_, clip)) = self.open_clip(s).filter(|_| !self.selected.is_empty()) else {
            return false;
        };
        let next = without(&clip.notes, &self.selected);
        self.commit(st, clip, next);
        true
    }

    /// Snap note starts to the grid: the selected notes', or every note's.
    pub fn quantize(&mut self, st: &Shared, s: &Snapshot) {
        let Some((_, clip)) = self.open_clip(s).filter(|(_, c)| c.is_midi()) else {
            return;
        };
        let (_, step) = grid(&s.transport);
        let snapped = |(i, n): (usize, &Note)| Note {
            beat: if self.selected.is_empty() || self.selected.contains(&i) {
                ((n.beat / step).round() * step).max(0.0)
            } else {
                n.beat
            },
            ..*n
        };
        let next = clip.notes.iter().enumerate().map(snapped).collect();
        self.commit(st, clip, next);
    }

    /// The clip shown and its track, while it is still in the session.
    fn open_clip<'a>(&self, s: &'a Snapshot) -> Option<(&'a Track, &'a Clip)> {
        let id = self.clip?;
        s.tracks
            .iter()
            .find_map(|t| t.clips.iter().find(|c| c.id == id).map(|c| (t, c)))
    }

    /// Open clip `id` (centred on its notes).
    pub fn open(&mut self, id: u32) {
        *self = PianoRoll {
            clip: Some(id),
            ..PianoRoll::default()
        };
    }

    /// Draw the open clip; returns a command its buttons fired.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        s: &Snapshot,
        st: &Shared,
        keys: &Keymap,
    ) -> Option<Command> {
        let Some((track, clip)) = self.open_clip(s) else {
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "Double-click a clip: a MIDI clip's notes, an audio clip's pitch",
                FontId::proportional(12.0),
                DIM,
            );
            return None;
        };
        if !clip.is_midi() {
            crate::audio_clip::show(ui, area, track, clip, s, st);
            return None;
        }
        let tempo = s.transport.tempo;
        let (skip, span) = (clip.skip(tempo), clip.span(tempo));
        let (bar, step) = grid(&s.transport);
        let notes = self.work.clone().unwrap_or_else(|| clip.notes.clone());
        let p = ui.painter().clone();

        // Header: what is open.
        let head = Rect::from_min_size(area.min, Vec2::new(area.width(), HEAD));
        p.rect_filled(head, 0.0, PANEL);
        p.line_segment(
            [head.left_bottom(), head.right_bottom()],
            Stroke::new(1.0, LINE),
        );
        p.text(
            head.left_center() + Vec2::new(10.0, 0.0),
            Align2::LEFT_CENTER,
            format!("{}  ·  {}", track.name, clip.name),
            FontId::proportional(12.0),
            FG,
        );
        p.text(
            head.right_center() - Vec2::new(96.0, 0.0),
            Align2::RIGHT_CENTER,
            summary(notes.len(), span / bar),
            FontId::proportional(11.0),
            DIM,
        );
        // Quantize: note starts to the grid (the selection, or every note).
        let q = Rect::from_min_size(
            pos2(head.right() - 86.0, head.top() + 3.0),
            Vec2::new(78.0, HEAD - 6.0),
        );
        let qr = ui
            .put(
                q,
                egui::Button::new(egui::RichText::new("Quantize").size(11.0)),
            )
            .on_hover_text(keys.tip("Snap note starts to the grid", Command::Quantize));
        let fired = qr.clicked().then_some(Command::Quantize);

        let all = Rect::from_min_max(pos2(area.left(), head.bottom()), area.max);
        let body = Rect::from_min_max(all.min, pos2(all.right(), all.bottom() - VEL_H));
        let lane = Rect::from_min_max(pos2(all.left() + KEYS_W, body.bottom()), all.max);
        let keys = Rect::from_min_max(body.min, pos2(body.left() + KEYS_W, body.bottom()));
        let grid = Rect::from_min_max(pos2(keys.right(), body.top()), body.max);
        let rows = (body.height() / ROW).floor().max(1.0);
        // Start showing the notes' range with a little room (or around middle C).
        let (lo, hi) = (
            notes
                .iter()
                .map(|n| f32::from(n.key))
                .reduce(f32::min)
                .unwrap_or(60.0),
            notes
                .iter()
                .map(|n| f32::from(n.key))
                .reduce(f32::max)
                .unwrap_or(60.0),
        );
        let fit = if hi - lo + 4.0 <= rows {
            hi + 2.0 + ((rows - (hi - lo + 4.0)) / 2.0).floor()
        } else {
            hi + 2.0
        };
        let mut top = self.top.unwrap_or(fit);
        if ui.rect_contains_pointer(body) {
            top += ui.input(|i| i.raw_scroll_delta.y) / ROW;
        }
        // A view taller than the 128 keys keeps the top key at the top.
        top = top.max(rows - 1.0).min(127.0);
        self.top = Some(top);
        let y_of = |key: u8| body.top() + (top - f32::from(key)) * ROW;
        let key_at = |y: f32| (top - ((y - body.top()) / ROW).floor()).clamp(0.0, 127.0) as u8;
        let x_of = |beat: f64| grid.left() + ((beat - skip) / span) as f32 * grid.width();
        let beat_at = |x: f32| skip + f64::from((x - grid.left()) / grid.width()) * span;
        let snap = |beat: f64| (beat / step).round() * step;

        // Rows, keys and the grid.
        let p = p.with_clip_rect(body);
        p.rect_filled(grid, 0.0, GROUND);
        let first = key_at(body.bottom() - 1.0);
        for key in first..=(top as u8).min(127) {
            let y = y_of(key);
            let row = Rect::from_min_size(pos2(grid.left(), y), Vec2::new(grid.width(), ROW));
            if black(key) {
                p.rect_filled(row, 0.0, PANEL.gamma_multiply(0.7));
            }
            // A keyboard: white keys full width, black keys shorter and dark.
            let k = Rect::from_min_size(pos2(keys.left(), y), Vec2::new(KEYS_W, ROW));
            if black(key) {
                p.rect_filled(k, 0.0, LIT.gamma_multiply(0.85));
                p.rect_filled(
                    Rect::from_min_size(k.min, Vec2::new(KEYS_W * 0.62, ROW)),
                    1.0,
                    GROUND,
                );
            } else {
                p.rect_filled(k, 0.0, LIT.gamma_multiply(0.85));
                if matches!(key % 12, 4 | 11) {
                    p.line_segment([k.left_top(), k.right_top()], Stroke::new(1.0, PANEL));
                }
            }
            if key % 12 == 0 {
                p.line_segment(
                    [pos2(keys.left(), y + ROW), pos2(grid.right(), y + ROW)],
                    Stroke::new(1.0, LINE),
                );
                p.text(
                    k.right_center() - Vec2::new(4.0, 0.0),
                    Align2::RIGHT_CENTER,
                    format!("{}{}", NAMES[0], i32::from(key / 12) - 2),
                    FontId::proportional(9.5),
                    GROUND,
                );
            }
        }
        let mut b = (skip / step).ceil() * step;
        while b <= skip + span {
            let x = x_of(b);
            let strong = (b / bar).fract().abs() < 1e-9;
            let beat = (b % 1.0).abs() < 1e-9;
            let col = if strong {
                LINE.gamma_multiply(1.6)
            } else if beat {
                LINE
            } else {
                LINE.gamma_multiply(0.5)
            };
            p.line_segment(
                [pos2(x, grid.top()), pos2(x, grid.bottom())],
                Stroke::new(1.0, col),
            );
            b += step;
        }
        // The playhead, when it is inside this clip.
        let now = s.beat - clip.start + skip;
        if s.activity.is_transport() && now >= skip && now <= skip + span {
            let x = x_of(now);
            p.line_segment(
                [pos2(x, grid.top()), pos2(x, grid.bottom())],
                Stroke::new(1.0, AMBER),
            );
        }

        // Notes.
        let col = track_color(track);
        let rects: Vec<Rect> = notes
            .iter()
            .map(|n| {
                Rect::from_min_max(
                    pos2(x_of(n.beat), y_of(n.key) + 1.0),
                    pos2(
                        x_of(n.beat + n.len).max(x_of(n.beat) + 3.0),
                        y_of(n.key) + ROW - 1.0,
                    ),
                )
            })
            .collect();
        for (i, (n, r)) in notes.iter().zip(&rects).enumerate() {
            let sel = self.selected.contains(&i);
            p.rect_filled(*r, 2.0, col.gamma_multiply(0.35 + 0.65 * n.velocity));
            p.rect_stroke(
                *r,
                2.0,
                Stroke::new(1.0, if sel { FG } else { col.gamma_multiply(0.5) }),
            );
        }
        // The recorded sustain pedal: a bar along the foot of the notes wherever it is down.
        for (from, to) in clip.sustained(skip + span) {
            let (a, b) = (x_of(from.max(skip)), x_of(to.min(skip + span)));
            if b > a {
                p.rect_filled(
                    Rect::from_min_max(pos2(a, body.bottom() - 5.0), pos2(b, body.bottom() - 1.0)),
                    1.0,
                    col.gamma_multiply(0.8),
                );
            }
        }

        // Editing.
        let resp = ui.interact(
            grid,
            ui.id().with(("piano", clip.id)),
            Sense::click_and_drag(),
        );
        let hit = |p: egui::Pos2| rects.iter().rposition(|r| r.contains(p));
        if let Some(h) = resp.hover_pos() {
            if let Some(i) = hit(h) {
                ui.ctx().set_cursor_icon(if h.x > rects[i].right() - EDGE {
                    CursorIcon::ResizeHorizontal
                } else {
                    CursorIcon::Grab
                });
            }
        }
        let origin = ui.input(|i| i.pointer.press_origin());
        if resp.drag_started() {
            if let Some(o) = origin {
                if let Some(i) = hit(o) {
                    let grab = if o.x > rects[i].right() - EDGE {
                        Grab::Length
                    } else {
                        Grab::Move
                    };
                    self.drag = Some(Drag {
                        index: i,
                        grab,
                        from: o,
                        start: notes[i],
                    });
                    self.selected = vec![i];
                    self.work = Some(notes.clone());
                }
            }
        }
        if let (Some(d), Some(p), Some(work)) =
            (&self.drag, resp.interact_pointer_pos(), self.work.as_mut())
        {
            let dbeat = f64::from(p.x - d.from.x) / f64::from(grid.width()) * span;
            let n = &mut work[d.index];
            match d.grab {
                Grab::Move => {
                    n.beat = snap(d.start.beat + dbeat).max(0.0);
                    let dk = -((p.y - d.from.y) / ROW).round() as i32;
                    n.key = (i32::from(d.start.key) + dk).clamp(0, 127) as u8;
                }
                Grab::Length => {
                    n.len = snap(d.start.beat + d.start.len + dbeat).max(d.start.beat + step)
                        - d.start.beat
                }
            }
        }
        if resp.drag_stopped() {
            if let Some(work) = self.work.take() {
                self.commit(st, clip, work.into_vec());
            }
            self.drag = None;
        }
        if resp.double_clicked() {
            if let Some(i) = resp.interact_pointer_pos().and_then(hit) {
                let mut next = notes.to_vec();
                next.remove(i);
                self.selected.clear();
                self.commit(st, clip, next);
            }
        } else if resp.clicked() {
            if let Some(pt) = resp.interact_pointer_pos() {
                match hit(pt) {
                    Some(i) => self.selected = vec![i],
                    None => {
                        let beat = (beat_at(pt.x) / step).floor() * step;
                        let mut next = notes.to_vec();
                        next.push(Note {
                            beat,
                            len: step,
                            key: key_at(pt.y),
                            velocity: 0.8,
                        });
                        self.selected.clear();
                        self.commit(st, clip, next);
                    }
                }
            }
        }
        p.line_segment(
            [
                pos2(keys.right(), body.top()),
                pos2(keys.right(), body.bottom()),
            ],
            Stroke::new(1.0, LINE),
        );
        self.velocities(ui, lane, st, clip, &notes, &x_of, col);
        fired
    }

    /// The velocity lane: a stem per note, its height the velocity; drag
    /// one up or down (applied on release).
    #[allow(clippy::too_many_arguments)]
    fn velocities(
        &mut self,
        ui: &mut egui::Ui,
        lane: Rect,
        st: &Shared,
        clip: &Clip,
        notes: &SharedVec<Note>,
        x_of: &dyn Fn(f64) -> f32,
        col: egui::Color32,
    ) {
        let p = ui
            .painter()
            .with_clip_rect(lane.expand2(Vec2::new(KEYS_W, 0.0)));
        p.rect_filled(lane, 0.0, PANEL);
        p.line_segment(
            [lane.left_top() - Vec2::new(KEYS_W, 0.0), lane.right_top()],
            Stroke::new(1.0, LINE),
        );
        p.text(
            pos2(lane.left() - KEYS_W + 6.0, lane.top() + 4.0),
            Align2::LEFT_TOP,
            "Velocity",
            FontId::proportional(9.5),
            DIM,
        );
        let inner = lane.shrink2(Vec2::new(0.0, 6.0));
        let y_of = |v: f32| inner.bottom() - v * inner.height();
        let shown = self.work.clone().unwrap_or_else(|| notes.clone());
        for (i, n) in shown.iter().enumerate() {
            let x = x_of(n.beat) + 1.5;
            let ink = if self.selected.contains(&i) { FG } else { col };
            p.line_segment(
                [pos2(x, inner.bottom()), pos2(x, y_of(n.velocity))],
                Stroke::new(2.0, ink.gamma_multiply(0.8)),
            );
            p.circle_filled(pos2(x, y_of(n.velocity)), 2.5, ink);
        }
        let resp = ui.interact(
            lane,
            ui.id().with(("velocity", clip.id)),
            Sense::click_and_drag(),
        );
        let nearest = |px: f32| {
            shown
                .iter()
                .enumerate()
                .map(|(i, n)| (i, (x_of(n.beat) - px).abs()))
                .filter(|(_, d)| *d < 8.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };
        if resp.drag_started() {
            if let Some(i) = ui
                .input(|i| i.pointer.press_origin())
                .and_then(|o| nearest(o.x))
            {
                self.selected = vec![i];
                self.work = Some(shown.clone());
            }
        }
        if let (Some(pos), Some(work), [i]) = (
            resp.interact_pointer_pos(),
            self.work.as_mut(),
            self.selected.as_slice(),
        ) {
            if resp.dragged() {
                work[*i].velocity = ((inner.bottom() - pos.y) / inner.height()).clamp(0.01, 1.0);
            }
        }
        if resp.drag_stopped() {
            if let Some(work) = self.work.take() {
                self.commit(st, clip, work.into_vec());
            }
        }
    }

    fn commit(&mut self, st: &Shared, clip: &Clip, notes: Vec<Note>) {
        // The studio tidies (sorts) notes, so a selection by index no longer holds.
        self.selected.clear();
        // Only a MIDI clip is ever open here, so this is not refused.
        let _ = studio::set_notes(st, clip.id, notes, None);
    }
}

/// A bar and a grid step, in beats.
fn grid(t: &Transport) -> (f64, f64) {
    let bar = f64::from(t.num) * 4.0 / f64::from(t.den);
    let step = match t.grid {
        0 => 0.25,
        1 => bar,
        g => 4.0 / f64::from(g),
    };
    (bar, step)
}

/// The note editor's header count: "1 note  ·  1.5 bars" (a bar count to
/// a hundredth, so a clip trimmed off the bar line does not read whole).
fn summary(notes: usize, bars: f64) -> String {
    let bars = (bars * 100.0).round() / 100.0;
    let n = if notes == 1 { "note" } else { "notes" };
    let b = if bars == 1.0 { "bar" } else { "bars" };
    format!("{notes} {n}  ·  {bars} {b}")
}

#[cfg(test)]
mod summary_tests {
    use super::summary;

    #[test]
    fn the_header_counts_read_naturally() {
        assert_eq!(summary(1, 1.0), "1 note  ·  1 bar");
        assert_eq!(summary(16, 4.0), "16 notes  ·  4 bars");
        assert_eq!(summary(0, 1.5), "0 notes  ·  1.5 bars");
        assert_eq!(summary(3, 0.333333), "3 notes  ·  0.33 bars");
    }
}

/// `notes` without the ones at `selected`.
fn without(notes: &[Note], selected: &[usize]) -> Vec<Note> {
    notes
        .iter()
        .enumerate()
        .filter(|(i, _)| !selected.contains(i))
        .map(|(_, n)| *n)
        .collect()
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    fn note(beat: f64) -> Note {
        Note {
            beat,
            len: 1.0,
            key: 60,
            velocity: 0.8,
        }
    }

    /// A studio whose one MIDI clip (5) holds `notes`, and the roll open on it.
    fn roll(notes: Vec<Note>) -> (Shared, PianoRoll) {
        let mut track = Track::new(1, crate::session::Kind::Midi, "Keys".into());
        track.clips.push(Clip {
            id: 5,
            name: String::new(),
            file: String::new(),
            start: 0.0,
            offset: 0.0,
            length: 4.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: notes.into(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        let mut roll = PianoRoll::default();
        roll.open(5);
        (studio::test_shared(vec![track]), roll)
    }

    fn notes(st: &Shared) -> Vec<Note> {
        studio::snapshot(st).tracks[0].clips[0].notes.to_vec()
    }

    #[test]
    fn delete_takes_the_selected_notes_and_leaves_the_clip_alone_when_it_has_any() {
        assert_eq!(
            without(&[note(0.0), note(1.0), note(2.0)], &[0, 2]),
            vec![note(1.0)]
        );
        let (st, mut roll) = roll(vec![note(0.0), note(1.0)]);
        assert!(
            !roll.delete_selection(&st, &studio::snapshot(&st)),
            "nothing selected: the arrangement's Delete runs"
        );
        roll.selected = vec![1];
        assert!(
            roll.delete_selection(&st, &studio::snapshot(&st)),
            "notes selected: Delete is theirs"
        );
        assert_eq!(
            notes(&st),
            vec![note(0.0)],
            "only the selected note went; the clip stays"
        );
    }

    #[test]
    fn quantize_is_a_command_that_snaps_the_selected_notes_or_every_note() {
        use eframe::egui::{Event, InputState, Key, Modifiers};
        let mut input = InputState::default();
        input.events.push(Event::Key {
            key: Key::U,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        });
        assert_eq!(
            Keymap::defaults().pressed(&input, false),
            vec![Command::Quantize],
            "its chord is the keymap's, so it can be rebound"
        );
        let (st, mut roll) = roll(vec![note(0.1), note(1.3)]);
        let (_, step) = grid(&studio::snapshot(&st).transport);
        assert_eq!(step, 1.0);
        roll.selected = vec![1];
        roll.quantize(&st, &studio::snapshot(&st));
        assert_eq!(notes(&st), vec![note(0.1), note(1.0)]);
        roll.quantize(&st, &studio::snapshot(&st));
        assert_eq!(notes(&st), vec![note(0.0), note(1.0)]);
    }
}
