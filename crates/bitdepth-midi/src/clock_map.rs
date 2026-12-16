//! Message times on the audio device's clock.
//!
//! `stave-midi` stamps a message in its host ticks
//! ([`crate::host_now`]): `mach_absolute_time` on macOS, and elsewhere
//! nanoseconds on the system's monotonic clock counted from the first
//! reading in the process. The audio device layer stamps its cycles in
//! nanoseconds on that same monotonic clock, counted from the system's
//! own zero. The two run at one rate; only their zeros can differ (on
//! macOS they are the same). A [`ClockMap`] measures the difference
//! once and moves message times across.

/// The offset from `stave-midi`'s host time (as nanoseconds) to another
/// reading of the same monotonic clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockMap {
    offset: i64,
}

/// Readings taken to measure: the closest-bracketed one is kept.
const READS: usize = 16;

impl ClockMap {
    /// Measures against `now`, the other clock's reading in nanoseconds
    /// (e.g. `bitdepth_coreaudio::host_time_now`): each `stave-midi`
    /// reading is bracketed by two of `now`'s and the tightest bracket's
    /// middle taken, so the map is off by at most half that bracket
    /// (well under a microsecond; a frame at 48 kHz is 20.8 µs).
    pub fn measure(now: impl Fn() -> u64) -> Self {
        Self::measure_with(now, || crate::host_to_nanos(crate::host_now()))
    }

    /// [`measure`](Self::measure) with `stave-midi`'s side given (in
    /// nanoseconds): for tests with fake clocks.
    pub fn measure_with(now: impl Fn() -> u64, midi_now: impl Fn() -> u64) -> Self {
        let mut best: Option<(u64, i64)> = None;
        for _ in 0..READS {
            let before = now();
            let midi = midi_now();
            let after = now();
            let width = after.saturating_sub(before);
            let middle = before + width / 2;
            let offset = middle as i64 - midi as i64;
            if best.is_none_or(|(w, _)| width < w) {
                best = Some((width, offset));
            }
        }
        Self {
            offset: best.map_or(0, |(_, offset)| offset),
        }
    }

    /// A message's `time` ([`crate::Message::time`]) as the other
    /// clock's nanoseconds.
    pub fn nanos(&self, time: u64) -> u64 {
        (crate::host_to_nanos(time) as i64)
            .saturating_add(self.offset)
            .max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_offset_between_two_zeros_is_found() {
        // The device clock reads 5 s ahead of stave-midi's, each reading
        // advancing it 10 ns.
        let t = Cell::new(1_000u64);
        let now = || {
            t.set(t.get() + 10);
            t.get() + 5_000_000_000
        };
        let midi = || {
            t.set(t.get() + 10);
            t.get()
        };
        let map = ClockMap::measure_with(now, midi);
        assert_eq!(map.offset, 5_000_000_000);
    }

    #[test]
    fn the_tightest_bracket_wins() {
        // The first readings are far apart (a preemption); the later
        // ones tight. The device clock reads 1 µs ahead.
        let n = Cell::new(0u32);
        let t = Cell::new(0u64);
        let now = || {
            n.set(n.get() + 1);
            let step = if n.get() < 4 { 50_000 } else { 2 };
            t.set(t.get() + step);
            t.get() + 1_000
        };
        let midi = || {
            t.set(t.get() + 2);
            t.get()
        };
        let map = ClockMap::measure_with(now, midi);
        assert_eq!(map.offset, 1_000);
    }

    #[test]
    fn the_real_clocks_agree_within_a_frame() {
        let map = ClockMap::measure(|| crate::host_to_nanos(crate::host_now()));
        assert!(map.offset.abs() < 20_000, "{map:?}");
        let t = crate::host_now();
        assert!(map.nanos(t).abs_diff(crate::host_to_nanos(t)) < 20_000);
    }
}
