//! Where the song was at a host time: each device cycle publishes the
//! song frame its first sample plays at and that sample's host time
//! (`mach_absolute_time` ticks), so a timestamped controller message
//! lands on the frame that was playing when it was sent, not on the
//! block it happened to be read in.

use std::sync::atomic::{fence, AtomicBool, AtomicU64, Ordering};

/// One cycle's song frame and the host time it plays at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// The song frame of the cycle's first sample.
    pub frame: u64,
    /// The host time that sample plays at (the device's output time).
    pub host: u64,
    /// Whether the transport was playing.
    pub playing: bool,
}

/// The latest [`Anchor`], written by the audio thread each cycle and
/// read by any thread (a sequence lock: no allocation, no blocking).
#[derive(Default, Debug)]
pub struct Clock {
    /// Odd while a write is under way; 0 before the first.
    seq: AtomicU64,
    frame: AtomicU64,
    host: AtomicU64,
    playing: AtomicBool,
}

impl Clock {
    /// Publish `a` (one writer: the audio thread).
    pub fn publish(&self, a: Anchor) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        self.frame.store(a.frame, Ordering::Relaxed);
        self.host.store(a.host, Ordering::Relaxed);
        self.playing.store(a.playing, Ordering::Relaxed);
        self.seq.store(s + 2, Ordering::Release);
    }

    /// The latest anchor; `None` before any device cycle.
    pub fn anchor(&self) -> Option<Anchor> {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 == 0 {
                return None;
            }
            if s1 % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let a = Anchor {
                frame: self.frame.load(Ordering::Relaxed),
                host: self.host.load(Ordering::Relaxed),
                playing: self.playing.load(Ordering::Relaxed),
            };
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return Some(a);
            }
        }
    }
}

impl Anchor {
    /// The song frame (fractional) host time `t` falls on at
    /// `sample_rate`, `nanos` turning host ticks into nanoseconds.
    pub fn frame_at(&self, t: u64, sample_rate: f64, nanos: impl Fn(u64) -> u64) -> f64 {
        let seconds = |ticks: u64| nanos(ticks) as f64 * 1e-9;
        let offset = if t >= self.host {
            seconds(t - self.host)
        } else {
            -seconds(self.host - t)
        };
        self.frame as f64 + offset * sample_rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_maps_to_the_frame_playing_then() {
        // A fake host clock of 24 MHz ticks (Apple silicon's), at 48 kHz.
        let nanos = |t: u64| t * 125 / 3;
        let a = Anchor {
            frame: 96_000,
            host: 24_000_000,
            playing: true,
        };
        assert_eq!(a.frame_at(24_000_000, 48_000.0, nanos), 96_000.0);
        assert_eq!(a.frame_at(24_001_500, 48_000.0, nanos), 96_003.0);
        assert_eq!(a.frame_at(23_976_000, 48_000.0, nanos), 96_000.0 - 48.0);
    }

    #[test]
    fn readers_see_whole_anchors() {
        let clock = std::sync::Arc::new(Clock::default());
        assert_eq!(clock.anchor(), None);
        let writer = {
            let clock = clock.clone();
            std::thread::spawn(move || {
                for i in 1..200_000u64 {
                    clock.publish(Anchor {
                        frame: i,
                        host: i * 3,
                        playing: i % 2 == 0,
                    });
                }
            })
        };
        let mut seen = 0;
        while !writer.is_finished() {
            if let Some(a) = clock.anchor() {
                assert_eq!((a.host, a.playing), (a.frame * 3, a.frame % 2 == 0));
                seen += 1;
            }
        }
        writer.join().unwrap();
        assert!(seen > 0);
    }
}
