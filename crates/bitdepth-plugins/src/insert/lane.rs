//! One plugin parameter's automation lane, rendered into the block's
//! parameter changes.

use bitdepth_engine::automation::{Automated, LaneReader};
use bitdepth_engine::Transport;
use stave_host::realtime::ParamChange;

use super::timeline::Timeline;

/// Frames that must pass between two changes a lane emits.
pub const MIN_SPACING: usize = 16;

/// The smallest move of the normalized value worth a change.
pub const MIN_STEP: f64 = 1e-4;

/// A lane driving parameter `index`, with what it last sent.
pub struct ParamLane {
    pub index: u32,
    automated: Automated,
    /// The value last emitted; `None` before the first, or after the
    /// lane went quiet (so it re-sends when it resumes).
    last: Option<f64>,
    /// Frames still to wait, into the next block, before another change.
    hold: usize,
    /// Whether the lane drove the parameter this block.
    pub live: bool,
}

impl ParamLane {
    pub fn new(index: u32, lane: LaneReader) -> Self {
        Self {
            index,
            automated: Automated::new(lane),
            last: None,
            hold: 0,
            live: false,
        }
    }

    /// The value currently driving the control, if the lane is active.
    pub fn current(&self) -> Option<f64> {
        self.last
    }

    /// Size the render buffer. Allocates: call off the audio thread.
    pub fn prepare(&mut self, max_block: usize) {
        self.automated.prepare(max_block);
    }

    /// Render this block: a change wherever the value moved more than
    /// [`MIN_STEP`] from the last one sent, at least [`MIN_SPACING`]
    /// frames apart, each passed to `sent` too. Sets [`Self::live`]: true
    /// when the transport plays and the lane is active and not empty.
    pub fn render(
        &mut self,
        transport: &Transport,
        sample_rate: f64,
        frames: usize,
        changes: &mut Timeline<ParamChange>,
        mut sent: impl FnMut(u32, f64),
    ) {
        let Some(values) = self.automated.block(transport, sample_rate, frames) else {
            self.live = false;
            self.last = None;
            self.hold = 0;
            return;
        };
        self.live = true;
        let mut f = self.hold;
        while f < frames {
            let v = f64::from(values[f]);
            if self.last.is_none_or(|last| (v - last).abs() > MIN_STEP) {
                changes.push(ParamChange::new(f as u32, self.index, v));
                sent(self.index, v);
                self.last = Some(v);
                f += MIN_SPACING;
            } else {
                f += 1;
            }
        }
        self.hold = f - frames;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitdepth_engine::automation::{Lane, Point};

    #[test]
    fn a_ramp_sends_spaced_changes_and_a_hold_sends_none() {
        let (mut w, r) = Lane::new(4);
        // 120 BPM at 48 kHz: one beat is 24_000 frames.
        w.publish(&[
            Point::linear(0.0, 0.0),
            Point::linear(1.0, 1.0),
            Point::linear(10.0, 1.0),
        ])
        .unwrap();
        let mut lane = ParamLane::new(3, r);
        lane.prepare(100);
        let mut changes = Timeline::new();
        changes.reserve(64);
        let playing = Transport {
            playing: true,
            ..Transport::default()
        };
        lane.render(&playing, 48_000.0, 100, &mut changes, |_, _| {});
        let frames: Vec<u32> = changes.window(0, 100).iter().map(|c| c.frame).collect();
        assert_eq!(frames, [0, 16, 32, 48, 64, 80, 96]);
        // Next block: the spacing carries over (96 + 16 = frame 12).
        changes.clear();
        let next = Transport {
            position: 100,
            ..playing
        };
        lane.render(&next, 48_000.0, 100, &mut changes, |_, _| {});
        assert_eq!(changes.window(0, 100)[0].frame, 12);
        // Holding at 1.0: nothing after the first change.
        changes.clear();
        let held = Transport {
            position: 48_000,
            ..playing
        };
        lane.render(&held, 48_000.0, 100, &mut changes, |_, _| {});
        lane.render(
            &Transport {
                position: 48_100,
                ..playing
            },
            48_000.0,
            100,
            &mut changes,
            |_, _| {},
        );
        assert_eq!(changes.window(0, 100).len(), 1);
        // Stopped: not live.
        lane.render(
            &Transport::default(),
            48_000.0,
            100,
            &mut changes,
            |_, _| {},
        );
        assert!(!lane.live);
    }
}
