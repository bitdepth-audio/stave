//! Note schedules: what drives an instrument (or a note-aware effect)
//! through any [`Instance`](crate::instance::Instance). The events are
//! stave-core's own [`Event`]s; a VST3 plugin gets them converted at
//! its ABI.

pub use stave_core::{Event, EventKind, NoteEvent, NoteKind};

/// A note held from `on_s` to `off_s` (seconds), as a schedule entry.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Note {
    /// MIDI key, 0..=127.
    pub key: i16,
    /// Attack velocity, 0–1.
    pub velocity: f64,
    pub on_s: f64,
    pub off_s: f64,
}

impl Note {
    /// MIDI's customary default, 100 of 127.
    pub const DEFAULT_VELOCITY: f64 = 100.0 / 127.0;
}

/// A time-ordered set of events, sliced into per-block events.
#[derive(Clone, Debug, Default)]
pub struct NoteSchedule {
    /// (absolute frame, the event) — sorted by frame.
    events: Vec<(u64, EventKind)>,
}

impl NoteSchedule {
    pub fn new(notes: &[Note], sample_rate: f64) -> Self {
        let frame = |s: f64| (s.max(0.0) * sample_rate).round() as u64;
        let events = notes
            .iter()
            .flat_map(|n| {
                [
                    (
                        frame(n.on_s),
                        EventKind::Note(NoteEvent::on(n.key, n.velocity)),
                    ),
                    (frame(n.off_s), EventKind::Note(NoteEvent::off(n.key, 0.0))),
                ]
            })
            .collect();
        Self::sorted(events)
    }

    /// The notes and note expression of `events` at their frames from
    /// the schedule's start (a schedule is notes and what they play;
    /// channel expression is not scheduled here).
    pub fn of_events(events: &[Event]) -> Self {
        let scheduled =
            |e: &Event| matches!(e.kind, EventKind::Note(_) | EventKind::NoteExpression(_));
        Self::sorted(
            events
                .iter()
                .filter(|e| scheduled(e))
                .map(|e| (e.frame as u64, e.kind))
                .collect(),
        )
    }

    /// A held chord of `count` voices (note ids 0..count, keys a major
    /// third apart from C3) for `frames`; with `expression`, every 32
    /// frames each voice's pitch, timbre and pressure move (slow sines,
    /// each voice its own phase): the per-voice cost of playing
    /// expressively.
    pub fn voices(count: usize, expression: bool, frames: u64, velocity: f64) -> Self {
        let mut events: Vec<(u64, EventKind)> = (0..count)
            .map(|i| {
                (
                    0,
                    EventKind::Note(
                        NoteEvent::on(48 + (4 * i as i16) % 48, velocity).with_id(i as i32),
                    ),
                )
            })
            .collect();
        if expression {
            for f in (32..frames).step_by(32) {
                for i in 0..count {
                    let t = f as f32 / 48_000.0 + i as f32 * 0.37;
                    let wave = |hz: f32| (core::f32::consts::TAU * hz * t).sin();
                    let note = stave_core::NoteRef::id(i as i32);
                    for (kind, value) in [
                        (stave_core::NoteExpressionKind::Pitch, 0.5 * wave(5.0)),
                        (
                            stave_core::NoteExpressionKind::Timbre,
                            0.5 + 0.5 * wave(0.7),
                        ),
                        (
                            stave_core::NoteExpressionKind::Pressure,
                            0.5 + 0.5 * wave(1.3),
                        ),
                    ] {
                        events.push((
                            f,
                            EventKind::NoteExpression(stave_core::NoteExpressionEvent::new(
                                note, kind, value,
                            )),
                        ));
                    }
                }
            }
        }
        Self::sorted(events)
    }

    fn sorted(mut events: Vec<(u64, EventKind)>) -> Self {
        // Stable: at equal frames an off scheduled before an on stays first.
        events.sort_by_key(|(f, _)| *f);
        Self { events }
    }

    /// Notes held from frame 0 and never released (a steady chord).
    pub fn held(keys: &[i16], velocity: f64) -> Self {
        Self {
            events: keys
                .iter()
                .map(|&key| (0, EventKind::Note(NoteEvent::on(key, velocity))))
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Events falling in `[start, start + frames)`, frames made
    /// block-relative, appended to `out`.
    pub fn block(&self, start: u64, frames: usize, out: &mut Vec<Event>) {
        let end = start + frames as u64;
        let first = self.events.partition_point(|(f, _)| *f < start);
        for (f, kind) in self.events[first..].iter().take_while(|(f, _)| *f < end) {
            out.push(Event {
                frame: (f - start) as usize,
                kind: *kind,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(key: i16, on_s: f64, off_s: f64) -> Note {
        Note {
            key,
            velocity: 0.8,
            on_s,
            off_s,
        }
    }

    fn slice(s: &NoteSchedule, start: u64, frames: usize) -> Vec<Event> {
        let mut out = vec![];
        s.block(start, frames, &mut out);
        out
    }

    #[test]
    fn events_land_in_their_block_with_relative_frames() {
        let s = NoteSchedule::new(&[note(60, 0.5, 1.0)], 100.0); // frames 50, 100
        assert!(slice(&s, 0, 50).is_empty());
        assert_eq!(
            slice(&s, 32, 32),
            vec![Event::note(18, NoteEvent::on(60, 0.8))]
        );
        assert_eq!(
            slice(&s, 96, 32),
            vec![Event::note(4, NoteEvent::off(60, 0.0))]
        );
        assert!(slice(&s, 101, 1000).is_empty());
    }

    #[test]
    fn block_boundaries_are_half_open() {
        let s = NoteSchedule::new(&[note(1, 0.64, 2.0)], 100.0); // on at frame 64
        assert!(slice(&s, 0, 64).is_empty());
        assert_eq!(slice(&s, 64, 64)[0].frame, 0);
    }

    #[test]
    fn held_chord_starts_at_zero_and_never_releases() {
        let s = NoteSchedule::held(&[60, 64, 67], 0.8);
        assert_eq!(slice(&s, 0, 1).len(), 3);
        assert!(slice(&s, 1, 1_000_000).is_empty(), "no note-offs, ever");
    }

    #[test]
    fn events_keep_their_frames_from_the_start() {
        let on = Event::note(70, NoteEvent::on(60, 1.0));
        let s = NoteSchedule::of_events(&[on, Event::note(3, NoteEvent::off(61, 0.0))]);
        assert_eq!(
            slice(&s, 0, 64),
            vec![Event::note(3, NoteEvent::off(61, 0.0))]
        );
        assert_eq!(
            slice(&s, 64, 64),
            vec![Event::note(6, NoteEvent::on(60, 1.0))]
        );
    }

    #[test]
    fn a_voices_schedule_holds_its_chord_and_moves_each_voice_every_32_frames() {
        let s = NoteSchedule::voices(4, true, 128, 0.8);
        let first = slice(&s, 0, 32);
        assert_eq!(first.iter().filter(|e| e.as_note().is_some()).count(), 4);
        let next = slice(&s, 32, 32);
        assert_eq!(next.len(), 12, "three kinds for each of four voices");
        assert!(next
            .iter()
            .all(|e| e.frame == 0 && matches!(e.kind, EventKind::NoteExpression(_))));
        assert_eq!(
            slice(&NoteSchedule::voices(4, false, 128, 0.8), 1, 1000).len(),
            0
        );
    }
}
