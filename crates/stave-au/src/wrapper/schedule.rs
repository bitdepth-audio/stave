//! Scheduled parameter changes (`AudioUnitScheduleParameters`): the
//! host's immediate and ramped events for the next block, turned into
//! the block's timed change points, so an Audio Unit honours a ramp
//! sample-accurately as the VST3 and CLAP wrappers honour their points.
//!
//! A ramp becomes a point every [`RAMP_STEP`] frames along its line (the
//! plugin's smoother glides between them) and one at its end; the table
//! gets each param's value at the block's end, as the
//! [`ParamBlock`](stave_core::ParamBlock) contract has it. A host resends
//! a ramp that spans several blocks with its start offset moved back
//! (negative), so each block takes the part of the line it covers.

use stave_core::params::Params;
use stave_core::{ParamChange, ParamChangeKind, ParamId};

/// Events one block can carry; more are dropped and counted.
pub(crate) const SCHEDULE_CAP: usize = 128;
/// Change points one block can carry (as the VST3 wrapper's buffer).
pub(crate) const CHANGE_CAP: usize = 256;
/// A ramp's points are this many frames apart.
pub(crate) const RAMP_STEP: usize = 16;

/// A placeholder change point (a buffer's fill).
pub(crate) const NO_CHANGE: ParamChange = ParamChange {
    id: ParamId(0),
    frame: 0,
    value: 0.0,
    kind: ParamChangeKind::Value,
};

/// One scheduled event: `from` at frame `start` along a line to `to` at
/// `start + frames` (an immediate change: `frames` 0, `from == to`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Scheduled {
    pub id: ParamId,
    pub start: i64,
    pub frames: u32,
    pub from: f64,
    pub to: f64,
}

impl Scheduled {
    pub fn immediate(id: ParamId, offset: u32, value: f64) -> Self {
        Scheduled {
            id,
            start: i64::from(offset),
            frames: 0,
            from: value,
            to: value,
        }
    }

    pub fn ramp(id: ParamId, start: i32, frames: u32, from: f64, to: f64) -> Self {
        Scheduled {
            id,
            start: i64::from(start),
            frames,
            from,
            to,
        }
    }

    /// The line's value at `frame`.
    fn at(&self, frame: i64) -> f64 {
        let end = self.start + i64::from(self.frames);
        if self.frames == 0 || frame >= end {
            self.to
        } else if frame <= self.start {
            self.from
        } else {
            self.from + (self.to - self.from) * (frame - self.start) as f64 / f64::from(self.frames)
        }
    }
}

const NO_SCHEDULED: Scheduled = Scheduled {
    id: ParamId(0),
    start: 0,
    frames: 0,
    from: 0.0,
    to: 0.0,
};

/// The events queued for the next block.
pub(crate) struct Schedule {
    events: [Scheduled; SCHEDULE_CAP],
    len: usize,
    dropped: u32,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            events: [NO_SCHEDULED; SCHEDULE_CAP],
            len: 0,
            dropped: 0,
        }
    }
}

impl Schedule {
    pub fn push(&mut self, event: Scheduled) {
        match self.events.get_mut(self.len) {
            Some(slot) => {
                *slot = event;
                self.len += 1;
            }
            None => self.dropped = self.dropped.saturating_add(1),
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// The queued events as change points for a block of `frames` into
    /// `dst`, ordered by frame (stable), each param's end-of-block value
    /// written to `params`; empties the queue. Returns the points written
    /// and the points (and events) dropped. Allocation-free.
    pub fn drain(
        &mut self,
        params: &dyn Params,
        frames: usize,
        dst: &mut [ParamChange],
    ) -> (usize, u32) {
        let last = frames.saturating_sub(1) as i64;
        let mut n = 0;
        let mut dropped = core::mem::take(&mut self.dropped);
        let mut put = |id: ParamId, frame: i64, value: f64| match dst.get_mut(n) {
            Some(slot) => {
                *slot = ParamChange {
                    id,
                    frame: frame.clamp(0, last) as usize,
                    value,
                    kind: ParamChangeKind::Value,
                };
                n += 1;
            }
            None => dropped = dropped.saturating_add(1),
        };
        let events = &self.events[..self.len];
        for (i, e) in events.iter().enumerate() {
            let Some(p) = params.by_id(e.id) else {
                continue;
            };
            let end = e.start + i64::from(e.frames);
            if e.frames == 0 || end <= 0 {
                // Immediate, or a ramp already over: its value, now.
                put(e.id, e.start, e.to);
            } else {
                let mut f = e.start.max(0);
                while f < end && f <= last {
                    put(e.id, f, e.at(f));
                    f += RAMP_STEP as i64;
                }
                if end <= last {
                    put(e.id, end, e.to);
                }
            }
            // The table: the value of this param's last event to end
            // (the later queued on a tie), at the block's end.
            let superseded = events.iter().enumerate().any(|(j, o)| {
                let o_end = o.start + i64::from(o.frames);
                o.id == e.id && (o_end > end || (o_end == end && j > i))
            });
            if !superseded {
                p.set_value(e.at(frames as i64));
            }
        }
        self.len = 0;
        // In place and stable (the standard sort may allocate).
        for i in 1..n {
            let mut j = i;
            while j > 0 && dst[j - 1].frame > dst[j].frame {
                dst.swap(j - 1, j);
                j -= 1;
            }
        }
        (n, dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_core::params::{AnyParam, FloatParam, Range};

    struct One(FloatParam);
    impl Params for One {
        fn count(&self) -> usize {
            1
        }
        fn by_index(&self, i: usize) -> Option<&dyn AnyParam> {
            (i == 0).then_some(&self.0 as &dyn AnyParam)
        }
    }

    fn table() -> One {
        One(FloatParam::new(ParamId(7), "x", Range::linear(0.0, 1.0)))
    }

    #[test]
    fn an_immediate_change_lands_at_its_offset() {
        let t = table();
        let mut s = Schedule::default();
        s.push(Scheduled::immediate(ParamId(7), 40, 0.5));
        let mut dst = [NO_CHANGE; CHANGE_CAP];
        let (n, dropped) = s.drain(&t, 64, &mut dst);
        assert_eq!((n, dropped), (1, 0));
        assert_eq!((dst[0].frame, dst[0].value), (40, 0.5));
        assert_eq!(t.0.value(), 0.5, "the table holds the block's end");
        assert_eq!(s.drain(&t, 64, &mut dst).0, 0, "drained once");
    }

    #[test]
    fn a_ramp_is_a_line_of_points_and_the_table_its_value_at_the_block_end() {
        let t = table();
        let mut s = Schedule::default();
        // 0 → 1 over 128 frames from frame 0; a 64-frame block covers half.
        s.push(Scheduled::ramp(ParamId(7), 0, 128, 0.0, 1.0));
        let mut dst = [NO_CHANGE; CHANGE_CAP];
        let (n, _) = s.drain(&t, 64, &mut dst);
        assert_eq!(n, 64 / RAMP_STEP);
        for (k, c) in dst[..n].iter().enumerate() {
            assert_eq!(c.frame, k * RAMP_STEP);
            assert!((c.value - (k * RAMP_STEP) as f64 / 128.0).abs() < 1e-12);
        }
        assert!(
            (t.0.value() - 0.5).abs() < 1e-12,
            "halfway at the block's end"
        );
        // The host resends it for the next block, 64 frames earlier.
        s.push(Scheduled::ramp(ParamId(7), -64, 128, 0.0, 1.0));
        let (n, _) = s.drain(&t, 64, &mut dst);
        assert_eq!(dst[0].frame, 0);
        assert!(
            (dst[0].value - 0.5).abs() < 1e-12,
            "picks up where it left off"
        );
        assert_eq!(
            (dst[n - 1].frame, dst[n - 1].value),
            (48, 0.875),
            "along the line"
        );
        // It ends on the block's boundary: its end is the table's, which
        // the smoother aims at after the last point.
        assert_eq!(t.0.value(), 1.0);
    }

    #[test]
    fn points_are_ordered_by_frame_and_overflow_is_counted() {
        let t = table();
        let mut s = Schedule::default();
        s.push(Scheduled::immediate(ParamId(7), 50, 0.9));
        s.push(Scheduled::immediate(ParamId(7), 10, 0.1));
        let mut dst = [NO_CHANGE; 1];
        let (n, dropped) = s.drain(&t, 64, &mut dst);
        assert_eq!((n, dropped), (1, 1));
        let mut dst = [NO_CHANGE; CHANGE_CAP];
        s.push(Scheduled::immediate(ParamId(7), 50, 0.9));
        s.push(Scheduled::immediate(ParamId(7), 10, 0.1));
        let (n, _) = s.drain(&t, 64, &mut dst);
        assert_eq!(
            dst[..n].iter().map(|c| c.frame).collect::<Vec<_>>(),
            [10, 50]
        );
        assert_eq!(
            t.0.value(),
            0.9,
            "the table holds the later change, not the later queued"
        );
    }
}
