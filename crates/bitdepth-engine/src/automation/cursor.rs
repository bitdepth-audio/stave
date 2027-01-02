//! Evaluating a point list at a beat, with a cached segment cursor so
//! sequential blocks cost O(frames) rather than O(points).

use super::point::Warp;
use super::Point;

/// Segments the cursor walks forward before falling back to a binary search.
const WALK: usize = 4;

/// How far past a frame's beat a point still counts as on that frame, in
/// frames. A point written at a frame's own position (seconds × tempo)
/// rounds a hair either side of the beat the frame plays at; this
/// keeps a step on its frame instead of a frame late.
const SNAP: f64 = 1e-6;

/// The index of the segment last evaluated (`points[seg] .. points[seg + 1]`).
///
/// It is only a hint: every lookup checks it against the beat, walks a few
/// segments forward for playback, and binary-searches after a jump. Reset
/// it when the point list changes.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cursor {
    seg: usize,
}

/// One segment's constants, so a run of frames inside it costs one warp each.
struct Segment {
    start: f64,
    inv_len: f64,
    from: f64,
    delta: f64,
    warp: Warp,
}

impl Segment {
    fn new(a: Point, b: Point) -> Self {
        Self {
            start: a.beat,
            inv_len: 1.0 / (b.beat - a.beat),
            from: f64::from(a.value),
            delta: f64::from(b.value) - f64::from(a.value),
            warp: Warp::new(a.curve),
        }
    }

    /// Its value at `beat`; a beat just before it (within [`SNAP`]) is
    /// its start.
    #[inline]
    fn at(&self, beat: f64) -> f32 {
        let t = ((beat - self.start) * self.inv_len).max(0.0);
        (self.from + self.delta * self.warp.at(t)) as f32
    }
}

impl Cursor {
    pub(crate) fn reset(&mut self) {
        self.seg = 0;
    }

    /// The value of `points` at `beat`; `None` if `points` is empty.
    pub(crate) fn value_at(&mut self, points: &[Point], beat: f64) -> Option<f32> {
        let (first, last) = (points.first()?, points[points.len() - 1]);
        Some(if beat.is_nan() || beat < first.beat {
            first.value
        } else if beat >= last.beat {
            last.value
        } else {
            let i = self.find(points, beat);
            Segment::new(points[i], points[i + 1]).at(beat)
        })
    }

    /// Fill `out[f]` with the value of `points` at `start + f · step`, a
    /// point within [`SNAP`] of a frame after it counting as on it. False
    /// (and `out` untouched) if `points` is empty.
    pub(crate) fn render(
        &mut self,
        points: &[Point],
        start: f64,
        step: f64,
        out: &mut [f32],
    ) -> bool {
        let Some(&first) = points.first() else {
            return false;
        };
        let last = points[points.len() - 1];
        let beat_of = |f: usize| start + f as f64 * step;
        // Where frame `f` stands for picking its segment.
        let snap = step.abs() * SNAP;
        let place = |f: usize| beat_of(f) + snap;
        let mut f = 0;
        while f < out.len() {
            let beat = place(f);
            if beat.is_nan() || beat < first.beat {
                out[f] = first.value;
                f += 1;
            } else if beat >= last.beat {
                if step >= 0.0 {
                    out[f..].fill(last.value);
                    break;
                }
                out[f] = last.value;
                f += 1;
            } else {
                let i = self.find(points, beat);
                let (a, b) = (points[i], points[i + 1]);
                let seg = Segment::new(a, b);
                // `find` guarantees the first frame is inside; stop at the edge.
                while f < out.len() {
                    let beat = place(f);
                    if beat.is_nan() || beat < a.beat || beat >= b.beat {
                        break;
                    }
                    out[f] = seg.at(beat_of(f));
                    f += 1;
                }
            }
        }
        true
    }

    /// The `i` with `points[i].beat <= beat < points[i + 1].beat`, given
    /// `points[0].beat <= beat < points[last].beat`. Updates the cursor.
    fn find(&mut self, points: &[Point], beat: f64) -> usize {
        let top = points.len() - 2;
        let mut i = self.seg;
        if i <= top && points[i].beat <= beat {
            let stop = (i + WALK).min(top);
            while i < stop && points[i + 1].beat <= beat {
                i += 1;
            }
            if beat < points[i + 1].beat {
                self.seg = i;
                return i;
            }
        }
        i = points.partition_point(|p| p.beat <= beat) - 1;
        self.seg = i;
        i
    }
}
