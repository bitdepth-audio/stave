//! What the stream's callback sees each cycle: deinterleaved input,
//! output to fill, and the cycle's timestamps.

use crate::planar::Planar;

/// A position in the stream and the host time it maps to, the same pair
/// on every backend.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timestamp {
    /// Frames on the device's sample clock (macOS), or since the stream
    /// opened (Windows, Linux). Either way it advances by a cycle's
    /// frames from one cycle to the next.
    pub sample_time: f64,
    /// Nanoseconds on the host clock, the system's monotonic one, which
    /// [`host_time_now`](crate::host_time_now) reads.
    pub host_time: u64,
}

/// One IO cycle. Output starts zeroed; whatever the callback leaves in it
/// is played.
pub struct IoContext<'a> {
    frames: usize,
    input: &'a Planar,
    output: &'a mut Planar,
    now: Timestamp,
    input_time: Timestamp,
    output_time: Timestamp,
}

impl<'a> IoContext<'a> {
    pub(crate) fn new(
        frames: usize,
        input: &'a Planar,
        output: &'a mut Planar,
        now: Timestamp,
        input_time: Timestamp,
        output_time: Timestamp,
    ) -> Self {
        Self {
            frames,
            input,
            output,
            now,
            input_time,
            output_time,
        }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// When the device called for this cycle.
    pub fn now(&self) -> Timestamp {
        self.now
    }

    /// When the input samples were captured (at the converter). Windows,
    /// Linux: the cycle's own time, as the input crosses a ring.
    pub fn input_time(&self) -> Timestamp {
        self.input_time
    }

    /// When the output samples will be played (at the converter).
    pub fn output_time(&self) -> Timestamp {
        self.output_time
    }

    pub fn input_channels(&self) -> usize {
        self.input.channels()
    }

    pub fn output_channels(&self) -> usize {
        self.output.channels()
    }

    pub fn input(&self, ch: usize) -> &[f32] {
        self.input.channel(ch, self.frames)
    }

    pub fn output(&mut self, ch: usize) -> &mut [f32] {
        self.output.channel_mut(ch, self.frames)
    }

    /// Input and output at once (for passthrough and in-place graphs).
    pub fn split(&mut self) -> (Inputs<'_>, Outputs<'_>) {
        (
            Inputs {
                planar: self.input,
                frames: self.frames,
            },
            Outputs {
                planar: self.output,
                frames: self.frames,
            },
        )
    }
}

/// Read access to every input channel.
pub struct Inputs<'a> {
    planar: &'a Planar,
    frames: usize,
}

impl Inputs<'_> {
    pub fn channels(&self) -> usize {
        self.planar.channels()
    }

    pub fn channel(&self, ch: usize) -> &[f32] {
        self.planar.channel(ch, self.frames)
    }
}

/// Write access to every output channel.
pub struct Outputs<'a> {
    planar: &'a mut Planar,
    frames: usize,
}

impl Outputs<'_> {
    pub fn channels(&self) -> usize {
        self.planar.channels()
    }

    pub fn channel(&mut self, ch: usize) -> &mut [f32] {
        self.planar.channel_mut(ch, self.frames)
    }

    /// Every output channel at once, as disjoint mutable slices in order,
    /// for handing a whole bus to an engine. Allocation-free.
    pub fn each_mut(&mut self) -> impl Iterator<Item = &mut [f32]> {
        self.planar.channels_mut(self.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    #[test]
    fn host_time_is_nanoseconds_on_a_clock_that_tracks_the_wall_clock() {
        use std::time::{Duration, Instant};
        let (host, wall) = (crate::host_time_now(), Instant::now());
        std::thread::sleep(Duration::from_millis(50));
        let (host, wall) = (
            crate::host_time_now() - host,
            wall.elapsed().as_nanos() as u64,
        );
        assert!(
            host.abs_diff(wall) < 5_000_000,
            "host {host} ns, wall {wall} ns"
        );
        // The system's counter converts in proportion.
        let million = crate::host_time_to_nanos(1_000_000);
        assert!(million > 0);
        assert!(crate::host_time_to_nanos(3_000_000).abs_diff(3 * million) <= 3);
    }

    #[test]
    fn split_passthrough() {
        let mut input = Planar::new(1, 8);
        input
            .channel_mut(0, 4)
            .copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
        let mut output = Planar::new(2, 8);
        let t = Timestamp::default();
        let mut ctx = IoContext::new(4, &input, &mut output, t, t, t);
        assert_eq!(
            (ctx.input_channels(), ctx.output_channels(), ctx.frames()),
            (1, 2, 4)
        );
        let (i, mut o) = ctx.split();
        for ch in 0..o.channels() {
            o.channel(ch).copy_from_slice(i.channel(0));
        }
        assert_eq!(ctx.output(1), &[1.0, 2.0, 3.0, 4.0]);
    }
}
