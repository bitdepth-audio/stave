//! An automation lane: the UI-side writer and the audio-side reader of one
//! parameter's point list.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::cursor::Cursor;
use super::{Point, PublishError};
use crate::triple::{triple, ReadEnd, WriteEnd};

/// One preallocated point list.
struct Slot {
    points: Box<[Point]>,
    len: usize,
}

/// Constructor for a lane's two ends.
pub struct Lane;

impl Lane {
    /// A lane holding up to `capacity` points, empty and active. Returns
    /// the UI-thread writer and the audio-thread reader. All memory is
    /// allocated here: three slots of `capacity` points.
    #[allow(clippy::new_ret_no_self)] // the API is the pair of ends
    pub fn new(capacity: usize) -> (LaneWriter, LaneReader) {
        let slot = || Slot {
            points: vec![Point::linear(0.0, 0.0); capacity].into_boxed_slice(),
            len: 0,
        };
        let (write, read) = triple([slot(), slot(), slot()]);
        let active = Arc::new(AtomicBool::new(true));
        (
            LaneWriter {
                end: write,
                capacity,
                active: active.clone(),
            },
            LaneReader {
                end: read,
                active,
                cursor: Cursor::default(),
            },
        )
    }
}

/// The UI-thread end of a lane: replaces the point list and toggles the
/// lane on and off. Never waits for the reader.
pub struct LaneWriter {
    end: WriteEnd<Slot>,
    capacity: usize,
    active: Arc<AtomicBool>,
}

impl LaneWriter {
    /// Most points `publish` accepts.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Replace the whole point list. The reader picks it up at its next
    /// `value_at` or `render` and sees either the old list or this one,
    /// never a mix. `points` must be sorted by beat (equal beats make a
    /// step), with values in `0..=1` and curves in `-1..=1`; otherwise the
    /// lane keeps its old list and this returns why.
    pub fn publish(&mut self, points: &[Point]) -> Result<(), PublishError> {
        let capacity = self.capacity();
        if points.len() > capacity {
            return Err(PublishError::TooManyPoints {
                len: points.len(),
                capacity,
            });
        }
        let mut prev = f64::NEG_INFINITY;
        for (index, p) in points.iter().enumerate() {
            if !p.beat.is_finite() || p.beat < prev {
                return Err(PublishError::Unsorted { index });
            }
            if !(0.0..=1.0).contains(&p.value) || !(-1.0..=1.0).contains(&p.curve) {
                return Err(PublishError::OutOfRange { index });
            }
            prev = p.beat;
        }
        let slot = self.end.slot();
        slot.points[..points.len()].copy_from_slice(points);
        slot.len = points.len();
        self.end.publish();
        Ok(())
    }

    /// Turn the lane on or off. An inactive lane is ignored and the
    /// parameter keeps its manual value: Ableton's "automation overridden
    /// by a manual change", re-enabled to resume.
    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
    }
}

/// The audio-thread end of a lane: evaluates the newest published list.
///
/// Never allocates, locks or waits. There is exactly one reader per lane;
/// it is `Send` (move it into the processor) but not `Clone`.
pub struct LaneReader {
    end: ReadEnd<Slot>,
    active: Arc<AtomicBool>,
    cursor: Cursor,
}

impl LaneReader {
    /// Whether the lane is on (see [`LaneWriter::set_active`]).
    #[inline]
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// The normalized value at `beat`, or `None` if the lane is inactive
    /// or empty. Before the first point it is the first point's value;
    /// after the last, the last's.
    pub fn value_at(&mut self, beat: f64) -> Option<f32> {
        if !self.take_newest() {
            return None;
        }
        let slot = self.end.get();
        self.cursor.value_at(&slot.points[..slot.len], beat)
    }

    /// Fill `out[f]` with the value at `start_beat + f · beats_per_frame`.
    /// Returns false, leaving `out` untouched, if the lane is inactive or
    /// empty. Costs O(frames + segments crossed) during playback; a jump
    /// costs one binary search.
    pub fn render(&mut self, start_beat: f64, beats_per_frame: f64, out: &mut [f32]) -> bool {
        if !self.take_newest() {
            return false;
        }
        let slot = self.end.get();
        self.cursor
            .render(&slot.points[..slot.len], start_beat, beats_per_frame, out)
    }

    /// Pick up a newly published list (resetting the cursor); false if
    /// the lane is inactive.
    #[inline]
    fn take_newest(&mut self) -> bool {
        if self.end.refresh() {
            self.cursor.reset();
        }
        self.active()
    }
}
