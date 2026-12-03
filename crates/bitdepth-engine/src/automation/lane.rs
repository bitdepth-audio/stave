//! An automation lane: the UI-side writer and the audio-side reader of one
//! parameter's point list.

use super::buffer::{triple, ReadEnd, WriteEnd};
use super::cursor::Cursor;
use super::{Point, PublishError};

/// Constructor for a lane's two ends.
pub struct Lane;

impl Lane {
    /// A lane holding up to `capacity` points, empty and active. Returns
    /// the UI-thread writer and the audio-thread reader. All memory is
    /// allocated here: three slots of `capacity` points.
    #[allow(clippy::new_ret_no_self)] // the API is the pair of ends
    pub fn new(capacity: usize) -> (LaneWriter, LaneReader) {
        let (write, read) = triple(capacity);
        (
            LaneWriter { end: write },
            LaneReader {
                end: read,
                cursor: Cursor::default(),
            },
        )
    }
}

/// The UI-thread end of a lane: replaces the point list and toggles the
/// lane on and off. Never waits for the reader.
pub struct LaneWriter {
    end: WriteEnd,
}

impl LaneWriter {
    /// Most points `publish` accepts.
    pub fn capacity(&self) -> usize {
        self.end.capacity()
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
        self.end.publish(points);
        Ok(())
    }

    /// Turn the lane on or off. An inactive lane is ignored and the
    /// parameter keeps its manual value: Ableton's "automation overridden
    /// by a manual change", re-enabled to resume.
    pub fn set_active(&self, active: bool) {
        self.end.set_active(active);
    }
}

/// The audio-thread end of a lane: evaluates the newest published list.
///
/// Never allocates, locks or waits. There is exactly one reader per lane;
/// it is `Send` (move it into the processor) but not `Clone`.
pub struct LaneReader {
    end: ReadEnd,
    cursor: Cursor,
}

impl LaneReader {
    /// Whether the lane is on (see [`LaneWriter::set_active`]).
    #[inline]
    pub fn active(&self) -> bool {
        self.end.active()
    }

    /// The normalized value at `beat`, or `None` if the lane is inactive
    /// or empty. Before the first point it is the first point's value;
    /// after the last, the last's.
    pub fn value_at(&mut self, beat: f64) -> Option<f32> {
        if !self.take_newest() {
            return None;
        }
        self.cursor.value_at(self.end.points(), beat)
    }

    /// Fill `out[f]` with the value at `start_beat + f · beats_per_frame`.
    /// Returns false, leaving `out` untouched, if the lane is inactive or
    /// empty. Costs O(frames + segments crossed) during playback; a jump
    /// costs one binary search.
    pub fn render(&mut self, start_beat: f64, beats_per_frame: f64, out: &mut [f32]) -> bool {
        if !self.take_newest() {
            return false;
        }
        self.cursor
            .render(self.end.points(), start_beat, beats_per_frame, out)
    }

    /// Pick up a newly published list (resetting the cursor); false if
    /// the lane is inactive.
    #[inline]
    fn take_newest(&mut self) -> bool {
        if self.end.refresh() {
            self.cursor.reset();
        }
        self.end.active()
    }
}
