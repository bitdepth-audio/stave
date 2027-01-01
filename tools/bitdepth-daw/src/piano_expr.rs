//! The piano roll's per-note expression editing, without the drawing:
//! the strip's value scale, snapping pitch to semitones or a scale,
//! the pencil, line and point edits on a curve, and glides. Every edit
//! takes a curve's points and returns the new ones (tidied, a pencil
//! stroke thinned), which the roll commits as one undo step.

use crate::note_expr::{NoteCurve, NoteExprKind};
use crate::session::Note;

/// The tool the strip edits with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    /// Draw freehand: the stroke replaces what it passes over.
    #[default]
    Pencil,
    /// Drag a straight ramp: it replaces what it spans.
    Line,
    /// Click to add a point, drag one to move it, double-click to delete.
    Point,
}

/// A scale pitch snaps to: `root` (0 = C) and which of the twelve
/// semitones above it are in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    pub root: u8,
    pub degrees: [bool; 12],
}

impl Scale {
    /// Scale of pitch classes represented by a context's twelve-bit mask.
    pub const fn from_bits(root: u8, bits: u16) -> Self {
        let root = root % 12;
        let mut degrees = [false; 12];
        let mut pitch = 0;
        while pitch < 12 {
            if bits & (1 << pitch) != 0 {
                degrees[(pitch + 12 - root as usize) % 12] = true;
            }
            pitch += 1;
        }
        Self { root, degrees }
    }

    pub const fn major(root: u8) -> Self {
        Self {
            root: root % 12,
            degrees: [
                true, false, true, false, true, true, false, true, false, true, false, true,
            ],
        }
    }

    pub const fn minor(root: u8) -> Self {
        Self {
            root: root % 12,
            degrees: [
                true, false, true, true, false, true, false, true, true, false, true, false,
            ],
        }
    }

    fn contains(&self, pitch: i32) -> bool {
        self.degrees[(pitch - i32::from(self.root)).rem_euclid(12) as usize]
    }
}

/// Pitch `offset` (semitones from a note at absolute pitch `base`, its
/// key plus tuning) snapped: to whole semitones of absolute pitch, or,
/// with a scale, to its nearest degree (ties go down).
pub fn snap_pitch(offset: f32, base: f32, scale: Option<&Scale>) -> f32 {
    let target = base + offset;
    let Some(scale) = scale else {
        return target.round() - base;
    };
    let below = target.floor() as i32;
    let candidates = (below - 6..=below + 7).filter(|p| scale.contains(*p));
    let best = candidates
        .min_by(|a, b| {
            let (da, db) = ((*a as f32 - target).abs(), (*b as f32 - target).abs());
            da.total_cmp(&db).then(a.cmp(b))
        })
        .unwrap_or(below);
    best as f32 - base
}

/// The strip's value range for `kind`: timbre and pressure 0..=1; pitch
/// ±12 semitones, widened to show every point of `curve`.
pub fn range(kind: NoteExprKind, curve: Option<&NoteCurve>) -> (f32, f32) {
    match kind {
        NoteExprKind::Pitch => {
            let most = curve
                .map(|c| c.points.iter().map(|p| p[1].abs()).fold(0.0, f32::max))
                .unwrap_or(0.0);
            let r = 12f32.max((most / 12.0).ceil() * 12.0);
            (-r, r)
        }
        NoteExprKind::Timbre | NoteExprKind::Pressure => (0.0, 1.0),
    }
}

/// `points` with everything in `[from, to]` (beats, either order)
/// replaced by `new` (then sorted, tidied).
fn replace(
    kind: NoteExprKind,
    points: &[[f32; 2]],
    from: f32,
    to: f32,
    new: &[[f32; 2]],
) -> Vec<[f32; 2]> {
    let (lo, hi) = (from.min(to), from.max(to));
    let mut c = NoteCurve {
        kind,
        points: points
            .iter()
            .filter(|p| p[0] < lo || p[0] > hi)
            .chain(new)
            .copied()
            .collect(),
    };
    c.tidy();
    c.points
}

/// A pencil stroke `stroke` (`[beat, value]` as the pointer moved, in
/// any order of beats): replaces the curve over the beats it covers,
/// thinned as a recording is.
pub fn pencil(kind: NoteExprKind, points: &[[f32; 2]], stroke: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let Some((lo, hi)) = stroke
        .iter()
        .map(|p| p[0])
        .fold(None, |r: Option<(f32, f32)>, b| {
            Some(r.map_or((b, b), |(l, h)| (l.min(b), h.max(b))))
        })
    else {
        return points.to_vec();
    };
    let mut drawn = NoteCurve {
        kind,
        points: stroke.to_vec(),
    };
    drawn.tidy();
    // Keep the last value the pointer gave at each beat.
    drawn.points.dedup_by(|b, a| {
        if a[0] == b[0] {
            a[1] = b[1];
            true
        } else {
            false
        }
    });
    drawn.thin();
    replace(kind, points, lo, hi, &drawn.points)
}

/// A straight ramp from `a` to `b` (`[beat, value]`), replacing the
/// curve between them.
pub fn line(kind: NoteExprKind, points: &[[f32; 2]], a: [f32; 2], b: [f32; 2]) -> Vec<[f32; 2]> {
    replace(kind, points, a[0], b[0], &[a, b])
}

/// The point nearest `at` within `reach` (beats, value) of it, if any.
pub fn hit(points: &[[f32; 2]], at: [f32; 2], reach: [f32; 2]) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .filter(|(_, p)| (p[0] - at[0]).abs() <= reach[0] && (p[1] - at[1]).abs() <= reach[1])
        .min_by(|(_, p), (_, q)| {
            let d = |p: &[f32; 2]| {
                ((p[0] - at[0]) / reach[0]).powi(2) + ((p[1] - at[1]) / reach[1]).powi(2)
            };
            d(p).total_cmp(&d(q))
        })
        .map(|(i, _)| i)
}

/// Point `index` moved to `to`, kept between its neighbours' beats.
pub fn move_point(
    kind: NoteExprKind,
    points: &[[f32; 2]],
    index: usize,
    to: [f32; 2],
) -> Vec<[f32; 2]> {
    let mut v = points.to_vec();
    let Some(p) = v.get_mut(index) else {
        return v;
    };
    let lo = index.checked_sub(1).map_or(0.0, |i| points[i][0]);
    let hi = points.get(index + 1).map_or(f32::INFINITY, |n| n[0]);
    *p = [to[0].clamp(lo, hi), kind.clamp(to[1])];
    v
}

/// A point added at `at`.
pub fn add_point(kind: NoteExprKind, points: &[[f32; 2]], at: [f32; 2]) -> Vec<[f32; 2]> {
    let mut c = NoteCurve {
        kind,
        points: points.iter().copied().chain([at]).collect(),
    };
    c.tidy();
    c.points
}

/// Point `index` removed.
pub fn delete_point(points: &[[f32; 2]], index: usize) -> Vec<[f32; 2]> {
    let mut v = points.to_vec();
    if index < v.len() {
        v.remove(index);
    }
    v
}

/// The glide from `from` into `to`: `from`'s pitch curve holding its
/// pitch, then ramping over `time` beats to arrive at `to`'s pitch (key
/// and tuning) where `to` starts — or at `from`'s end, if `to` starts
/// later. Ordinary curve points; any earlier pitch curve on `from` is
/// kept before the ramp.
pub fn glide(from: &Note, to: &Note, time: f64) -> Vec<[f32; 2]> {
    let end = (to.beat - from.beat).clamp(0.0, from.len) as f32;
    let start = (end - time.max(0.0) as f32).max(0.0);
    let target = f32::from(to.key) + to.tuning - (f32::from(from.key) + from.tuning);
    let current = from
        .expression
        .iter()
        .find(|c| c.kind == NoteExprKind::Pitch)
        .cloned()
        .unwrap_or(NoteCurve {
            kind: NoteExprKind::Pitch,
            points: Vec::new(),
        });
    let hold = current.value_at(start);
    let mut points: Vec<[f32; 2]> = current
        .points
        .iter()
        .filter(|p| p[0] < start)
        .copied()
        .collect();
    points.extend([[start, hold], [end, target]]);
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: NoteExprKind = NoteExprKind::Pitch;

    #[test]
    fn pitch_snaps_to_semitones_or_to_the_scale() {
        // A note at 60.25 (C4 a quarter sharp): +1.6 lands on 62 (D).
        assert_eq!(snap_pitch(1.6, 60.25, None), 62.0 - 60.25);
        let c = Scale::major(0);
        // 61.4 (between C# and D) in C major: D (62); 61.0 exactly: C# is
        // out, C and D are equally near, so down to C.
        assert_eq!(snap_pitch(1.4, 60.0, Some(&c)), 2.0);
        assert_eq!(snap_pitch(1.0, 60.0, Some(&c)), 0.0);
        let a_minor = Scale::minor(9);
        assert_eq!(snap_pitch(-0.6, 60.0, Some(&a_minor)), -1.0, "B");
        assert_eq!(snap_pitch(11.7, 60.0, Some(&a_minor)), 12.0, "C5");
    }

    #[test]
    fn a_session_mode_uses_its_exact_degrees_for_pitch_snapping() {
        // C Lydian: C, D, E, F#, G, A, B. F natural is not a degree.
        let lydian = Scale::from_bits(0, 0b1010_1101_0101);
        assert_eq!(snap_pitch(6.1, 60.0, Some(&lydian)), 6.0);
        assert_eq!(snap_pitch(5.2, 60.0, Some(&lydian)), 4.0);
    }

    #[test]
    fn a_pencil_stroke_replaces_what_it_covers_and_thins() {
        let before = vec![[0.0, 0.0], [0.5, 3.0], [2.0, 5.0]];
        // Right to left, 50 samples of a straight line 1→2 over 0.2..0.8.
        let stroke: Vec<[f32; 2]> = (0..50)
            .rev()
            .map(|i| {
                let t = i as f32 / 49.0;
                [0.2 + 0.6 * t, 1.0 + t]
            })
            .collect();
        let after = pencil(P, &before, &stroke);
        assert_eq!(after.len(), 4, "{after:?}");
        assert_eq!(after[0], [0.0, 0.0]);
        assert_eq!(after[3], [2.0, 5.0], "outside the stroke stays");
        assert!((after[1][0] - 0.2).abs() < 1e-6 && (after[2][0] - 0.8).abs() < 1e-6);
        assert_eq!(pencil(P, &before, &[]), before);
    }

    #[test]
    fn line_and_point_edits() {
        let before = vec![[0.0, 0.0], [0.5, 3.0], [1.0, 1.0], [2.0, 5.0]];
        assert_eq!(
            line(P, &before, [1.5, 0.0], [0.25, -2.0]),
            vec![[0.0, 0.0], [0.25, -2.0], [1.5, 0.0], [2.0, 5.0]]
        );
        assert_eq!(hit(&before, [0.52, 2.9], [0.05, 0.5]), Some(1));
        assert_eq!(hit(&before, [0.7, 2.9], [0.05, 0.5]), None);
        assert_eq!(
            move_point(P, &before, 1, [1.7, 4.0])[1],
            [1.0, 4.0],
            "kept before its next neighbour"
        );
        let t = NoteExprKind::Timbre;
        assert_eq!(move_point(t, &[[0.0, 0.5]], 0, [0.0, 3.0])[0], [0.0, 1.0]);
        assert_eq!(add_point(P, &before, [0.75, 2.0])[2], [0.75, 2.0]);
        assert_eq!(delete_point(&before, 1).len(), 3);
    }

    #[test]
    fn a_glide_ramps_into_the_next_notes_pitch_where_it_starts() {
        let a = Note::new(0.0, 1.0, 60, 0.8);
        let mut b = Note::new(0.75, 1.0, 64, 0.8);
        b.tuning = 0.5;
        assert_eq!(glide(&a, &b, 0.25), vec![[0.5, 0.0], [0.75, 4.5]]);
        // The next note starts after this one ends: arrive at the end.
        let late = Note::new(3.0, 1.0, 55, 0.8);
        assert_eq!(glide(&a, &late, 0.25), vec![[0.75, 0.0], [1.0, -5.0]]);
        // An earlier bend is kept before the ramp and held into it.
        let mut bent = a.clone();
        crate::note_expr::set_curve(&mut bent.expression, P, vec![[0.0, 0.0], [0.25, 1.0]]);
        assert_eq!(
            glide(&bent, &b, 0.25),
            vec![[0.0, 0.0], [0.25, 1.0], [0.5, 1.0], [0.75, 4.5]]
        );
    }

    #[test]
    fn the_strip_shows_every_pitch_point() {
        assert_eq!(range(P, None), (-12.0, 12.0));
        let wide = NoteCurve {
            kind: P,
            points: vec![[0.0, -30.0]],
        };
        assert_eq!(range(P, Some(&wide)), (-36.0, 36.0));
        assert_eq!(range(NoteExprKind::Pressure, None), (0.0, 1.0));
    }
}
