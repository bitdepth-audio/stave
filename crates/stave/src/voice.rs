//! Notes into a [`VoiceRack`]'s events, and
//! [`play`]: an instrument's whole host-event bridge, the sustain pedal
//! and per-note expression included.

use stave_core::{Event, EventKind, Expression, NoteEvent, NoteExpressionEvent, NoteKind};
use stave_dsp::{Voice, VoiceEvent, VoiceRack};

/// A note as a voice rack event.
pub trait ToVoiceEvent {
    /// This note for a voice rack, its pitch resolved by `tuning` (key →
    /// Hz; tuning is the instrument's business), then moved by the
    /// note's own [`tuning`](NoteEvent::tuning) in semitones.
    fn voice_event(&self, tuning: impl Fn(i16) -> f32) -> VoiceEvent;
}

impl ToVoiceEvent for NoteEvent {
    fn voice_event(&self, tuning: impl Fn(i16) -> f32) -> VoiceEvent {
        let (id, key, channel) = (self.note_id, self.key, self.channel);
        match self.kind {
            NoteKind::On => VoiceEvent::On {
                id,
                key,
                channel,
                hz: if self.tuning == 0.0 {
                    tuning(key)
                } else {
                    tuning(key) * (self.tuning / 12.0).exp2()
                },
                velocity: self.velocity as f32,
            },
            NoteKind::Off => VoiceEvent::Off { id, key, channel },
            NoteKind::Choke => VoiceEvent::Choke { id, key, channel },
        }
    }
}

/// A note expression as a voice rack event: the notes it names take it.
pub fn expression_event(x: &NoteExpressionEvent) -> VoiceEvent {
    VoiceEvent::Expression {
        id: x.note.note_id,
        key: x.note.key,
        channel: x.note.channel,
        kind: x.kind,
        value: x.value,
    }
}

/// Play one host event on `rack`: a note, through `expression`'s
/// sustain pedal (a release the pedal holds waits for it to lift), or a
/// controller move into `expression` (lifting the pedal releases what it
/// held). Pitch bend, the mod wheel and pressure are left in
/// `expression` for the instrument to read; a note's own expression goes
/// to the voices it names (an expressive voice reads it smoothed, see
/// [`Voice::tick_expressive`]).
/// Returns the voice event a note on became (the instrument's own
/// bookkeeping reads its pitch and velocity).
pub fn play<V: Voice, const N: usize>(
    rack: &mut VoiceRack<V, N>,
    expression: &mut Expression,
    event: &Event,
    tuning: impl Fn(i16) -> f32,
) -> Option<VoiceEvent> {
    match event.kind {
        EventKind::Note(note) => {
            match note.kind {
                NoteKind::On => expression.note_on(note.key),
                NoteKind::Off => {
                    if !expression.note_off(note.key) {
                        return None;
                    }
                }
                NoteKind::Choke => {
                    expression.note_off(note.key);
                }
            }
            let voice = note.voice_event(tuning);
            rack.dispatch(voice);
            matches!(voice, VoiceEvent::On { .. }).then_some(voice)
        }
        EventKind::Expression(x) => {
            expression.apply(&x, |key| {
                rack.dispatch(VoiceEvent::Off {
                    id: -1,
                    key,
                    channel: -1,
                })
            });
            None
        }
        EventKind::NoteExpression(x) => {
            rack.dispatch(expression_event(&x));
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_core::{ExpressionEvent, ExpressionKind};

    /// A voice that sounds from note on until note off.
    #[derive(Default)]
    struct Gate(bool);

    impl Voice for Gate {
        fn prepare(&mut self, _: f32) {}
        fn reset(&mut self) {
            self.0 = false;
        }
        fn note_on(&mut self, _: f32, _: f32) {
            self.0 = true;
        }
        fn note_off(&mut self) {
            self.0 = false;
        }
        fn choke(&mut self) {
            self.0 = false;
        }
        fn active(&self) -> bool {
            self.0
        }
        fn level(&self) -> f32 {
            f32::from(u8::from(self.0))
        }
        fn tick(&mut self) -> (f32, f32) {
            (self.level(), self.level())
        }
    }

    #[test]
    fn the_sustain_pedal_holds_a_released_note_until_it_lifts() {
        let mut rack: VoiceRack<Gate, 4> =
            VoiceRack::new(stave_dsp::Steal::Oldest, |_| Gate::default());
        rack.prepare(48_000.0);
        let mut x = Expression::new();
        let pedal = |down: bool| {
            Event::expression(
                0,
                ExpressionEvent::new(ExpressionKind::Cc {
                    cc: 64,
                    value: if down { 1.0 } else { 0.0 },
                }),
            )
        };
        let key = |k: i16| f32::from(k);
        assert!(
            play(
                &mut rack,
                &mut x,
                &Event::note(0, NoteEvent::on(60, 1.0)),
                key
            )
            .is_some(),
            "an on reports itself"
        );
        play(&mut rack, &mut x, &pedal(true), key);
        play(
            &mut rack,
            &mut x,
            &Event::note(0, NoteEvent::off(60, 0.0)),
            key,
        );
        assert_eq!(rack.active_voices(), 1, "held by the pedal");
        play(&mut rack, &mut x, &pedal(false), key);
        assert_eq!(rack.active_voices(), 0, "released at the lift");
    }

    #[test]
    fn a_note_becomes_a_voice_event_with_its_tuned_pitch() {
        let on = NoteEvent {
            kind: NoteKind::On,
            key: 69,
            channel: 0,
            velocity: 0.5,
            note_id: -1,
            tuning: 0.0,
        };
        let VoiceEvent::On { hz, velocity, .. } = on.voice_event(|k| f32::from(k) * 2.0) else {
            panic!("an on stays an on");
        };
        assert_eq!((hz, velocity), (138.0, 0.5));
    }

    #[test]
    fn a_tuned_note_sounds_its_tuning_and_expression_reaches_its_voice() {
        let VoiceEvent::On { hz, .. } = NoteEvent::on(69, 1.0)
            .with_tuning(12.0)
            .voice_event(|_| 440.0)
        else {
            panic!("an on stays an on");
        };
        assert_eq!(hz, 880.0);
        let mut rack: VoiceRack<Gate, 4> =
            VoiceRack::new(stave_dsp::Steal::Oldest, |_| Gate::default());
        rack.prepare(48_000.0);
        let mut x = Expression::new();
        let key = |k: i16| f32::from(k);
        play(
            &mut rack,
            &mut x,
            &Event::note(0, NoteEvent::on(60, 1.0).with_id(3)),
            key,
        );
        let bend = Event::note_expression(
            0,
            stave_core::NoteRef::id(3),
            stave_core::NoteExpressionKind::Pitch,
            2.0,
        );
        assert!(play(&mut rack, &mut x, &bend, key).is_none());
        assert_eq!(
            rack.expression(0)
                .get(stave_core::NoteExpressionKind::Pitch),
            2.0
        );
    }
}
