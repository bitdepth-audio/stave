//! The engine's note and expression events as stave-host's, and the held
//! keys, sustain pedals and bends an all-notes-off resets.
//!
//! Notes keep their ids and tuning, and per-note expression
//! ([`EventKind::NoteExpr`]) becomes stave-core's
//! [`NoteExpression`](stave_core::EventKind::NoteExpression) event in
//! the notes' timeline, in order with them: stave-host sends it in each
//! plugin's own dialect (CLAP note expression, VST3 note expression,
//! MIDI 2.0 or MPE), so nothing here knows the plugin's format.

use bitdepth_engine::event::{cc, NO_ID};
use bitdepth_engine::{Event as EngineEvent, EventKind};
use stave_core::event::{Event, NoteEvent, NoteKind};
use stave_core::{NoteExpressionKind, NoteRef};
use stave_host::realtime::{Expression, ExpressionKind};

use super::timeline::Timeline;

/// Most note-offs one all-notes-off can produce: every key on every channel.
pub const MAX_RELEASES: usize = 16 * 128;
/// Most expression one all-notes-off can produce: a sustain-off and a
/// bend-centre on every channel.
pub const MAX_RESETS: usize = 16 * 2;

/// Which keys are down, which sustain pedals are down and which channels
/// are bent, per MIDI channel.
#[derive(Default)]
pub struct HeldNotes {
    keys: [u128; 16],
    /// Bit per channel: sustain (CC64) down.
    sustain: u16,
    /// Bit per channel: pitch bend away from centre.
    bent: u16,
}

impl HeldNotes {
    /// Translate one engine note or expression event into `notes` or
    /// `expression`, tracking what an all-notes-off must reset. Returns
    /// false for an event that is neither.
    ///
    /// An all-notes-off releases every held key, lifts every sustain
    /// pedal (so notes the pedal holds stop) and centres every bend; the
    /// mod wheel and other controllers keep their values.
    pub fn translate(
        &mut self,
        e: &EngineEvent,
        notes: &mut Timeline<Event>,
        expression: &mut Timeline<Expression>,
    ) -> bool {
        let frame = e.frame as usize;
        match e.kind {
            EventKind::NoteOn {
                channel,
                key,
                velocity,
                tuning,
                id,
            } => {
                self.set(channel, key, true);
                notes.push(Event::note(
                    frame,
                    note(NoteKind::On, channel, key, velocity, id).with_tuning(tuning),
                ));
            }
            EventKind::NoteOff {
                channel,
                key,
                velocity,
                id,
            } => {
                self.set(channel, key, false);
                notes.push(Event::note(
                    frame,
                    note(NoteKind::Off, channel, key, velocity, id),
                ));
            }
            EventKind::NoteExpr {
                id,
                channel,
                key,
                kind,
                value,
            } => {
                let Some(&kind) = NoteExpressionKind::ALL.get(usize::from(kind)) else {
                    return false;
                };
                let at = NoteRef {
                    note_id: id,
                    channel: i16::from(channel),
                    key: i16::from(key),
                };
                notes.push(Event::note_expression(frame, at, kind, value));
            }
            EventKind::Cc { channel, cc, value } => {
                if cc == cc::SUSTAIN {
                    flag(&mut self.sustain, channel, value >= 0.5);
                }
                expression.push(Expression::new(
                    e.frame,
                    channel,
                    ExpressionKind::Cc { cc, value },
                ));
            }
            EventKind::PitchBend { channel, value } => {
                flag(&mut self.bent, channel, value != 0.0);
                expression.push(Expression::new(
                    e.frame,
                    channel,
                    ExpressionKind::PitchBend(value),
                ));
            }
            EventKind::Pressure { channel, value } => {
                expression.push(Expression::new(
                    e.frame,
                    channel,
                    ExpressionKind::Pressure(value),
                ));
            }
            EventKind::AllNotesOff => {
                for (channel, keys) in self.keys.iter_mut().enumerate() {
                    for key in (0..128u8).filter(|k| *keys & (1u128 << k) != 0) {
                        notes.push(Event::note(
                            frame,
                            note(NoteKind::Off, channel as u8, key, 0.0, NO_ID),
                        ));
                    }
                    *keys = 0;
                }
                for channel in 0..16u8 {
                    let bit = 1u16 << channel;
                    if self.sustain & bit != 0 {
                        expression.push(Expression::new(
                            e.frame,
                            channel,
                            ExpressionKind::Cc {
                                cc: cc::SUSTAIN,
                                value: 0.0,
                            },
                        ));
                    }
                    if self.bent & bit != 0 {
                        expression.push(Expression::new(
                            e.frame,
                            channel,
                            ExpressionKind::PitchBend(0.0),
                        ));
                    }
                }
                (self.sustain, self.bent) = (0, 0);
            }
            EventKind::Param { .. } => return false,
        }
        true
    }

    /// Whether no key is down and no pedal holds a note (a plugin's
    /// note dialect may change without stranding a note).
    pub fn idle(&self) -> bool {
        self.keys.iter().all(|k| *k == 0) && self.sustain == 0
    }

    fn set(&mut self, channel: u8, key: u8, down: bool) {
        let (Some(keys), true) = (self.keys.get_mut(usize::from(channel)), key < 128) else {
            return;
        };
        if down {
            *keys |= 1u128 << key;
        } else {
            *keys &= !(1u128 << key);
        }
    }
}

/// Set or clear `channel`'s bit in `bits`.
fn flag(bits: &mut u16, channel: u8, on: bool) {
    let Some(bit) = 1u16.checked_shl(u32::from(channel)) else {
        return;
    };
    if on {
        *bits |= bit;
    } else {
        *bits &= !bit;
    }
}

fn note(kind: NoteKind, channel: u8, key: u8, velocity: f32, id: i32) -> NoteEvent {
    NoteEvent {
        kind,
        key: i16::from(key),
        channel: i16::from(channel),
        velocity: f64::from(velocity),
        note_id: id,
        tuning: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timelines() -> (Timeline<Event>, Timeline<Expression>) {
        let (mut n, mut x) = (Timeline::new(), Timeline::new());
        n.reserve(16);
        x.reserve(16);
        (n, x)
    }

    #[test]
    fn engine_note_expression_kinds_are_stave_cores() {
        use bitdepth_engine::event::note_expr;
        for (engine, stave) in [
            (note_expr::PITCH, NoteExpressionKind::Pitch),
            (note_expr::TIMBRE, NoteExpressionKind::Timbre),
            (note_expr::PRESSURE, NoteExpressionKind::Pressure),
        ] {
            assert_eq!(usize::from(engine), stave.index());
        }
    }

    #[test]
    fn notes_keep_their_ids_and_tuning_and_per_note_expression_follows_them() {
        let mut held = HeldNotes::default();
        let (mut out, mut expr) = timelines();
        let events = [
            EngineEvent::new(
                1,
                EventKind::NoteOn {
                    channel: 0,
                    key: 60,
                    velocity: 0.5,
                    tuning: 0.25,
                    id: 7,
                },
            ),
            EngineEvent::new(
                3,
                EventKind::NoteExpr {
                    id: 7,
                    channel: 0,
                    key: 60,
                    kind: bitdepth_engine::event::note_expr::PITCH,
                    value: -1.5,
                },
            ),
            EngineEvent::new(
                4,
                EventKind::NoteOff {
                    channel: 0,
                    key: 60,
                    velocity: 0.0,
                    id: 7,
                },
            ),
        ];
        for e in &events {
            assert!(held.translate(e, &mut out, &mut expr));
        }
        let got = out.window(0, 8);
        let on = got[0].as_note().unwrap();
        assert_eq!((on.note_id, on.tuning, on.velocity), (7, 0.25, 0.5));
        assert_eq!(
            got[1],
            Event::note_expression(
                3,
                NoteRef {
                    note_id: 7,
                    channel: 0,
                    key: 60
                },
                NoteExpressionKind::Pitch,
                -1.5
            )
        );
        assert_eq!(got[2].as_note().unwrap().note_id, 7);
        assert!(expr.window(0, 8).is_empty(), "no channel expression");
        assert!(
            !held.translate(
                &EngineEvent::new(
                    0,
                    EventKind::NoteExpr {
                        id: 7,
                        channel: 0,
                        key: 60,
                        kind: 200,
                        value: 0.0
                    }
                ),
                &mut out,
                &mut expr
            ),
            "an unknown kind is refused"
        );
    }

    #[test]
    fn all_notes_off_releases_exactly_the_held_keys() {
        let mut held = HeldNotes::default();
        let (mut out, mut expr) = timelines();
        let on = |key| EngineEvent::new(0, EventKind::note_on(1, key, 1.0));
        for e in [
            on(60),
            on(64),
            EngineEvent::new(2, EventKind::note_off(1, 60, 0.0)),
        ] {
            assert!(held.translate(&e, &mut out, &mut expr));
        }
        out.clear();
        held.translate(
            &EngineEvent::new(5, EventKind::AllNotesOff),
            &mut out,
            &mut expr,
        );
        let offs: Vec<(usize, NoteKind, i16)> = out
            .window(0, 8)
            .iter()
            .filter_map(|e| e.as_note().map(|n| (e.frame, n.kind, n.key)))
            .collect();
        assert_eq!(offs, [(5, NoteKind::Off, 64)]);
        assert!(
            expr.window(0, 8).is_empty(),
            "no pedal, no bend: nothing to reset"
        );
        assert!(!held.translate(
            &EngineEvent::new(
                0,
                EventKind::Param {
                    index: 0,
                    value: 0.0
                }
            ),
            &mut out,
            &mut expr
        ));
    }

    #[test]
    fn expression_passes_through_and_all_notes_off_lifts_the_pedal_and_centres_the_bend() {
        let mut held = HeldNotes::default();
        let (mut out, mut expr) = timelines();
        let ev = |frame, kind| EngineEvent::new(frame, kind);
        for e in [
            ev(
                1,
                EventKind::Cc {
                    channel: 0,
                    cc: cc::SUSTAIN,
                    value: 1.0,
                },
            ),
            ev(
                2,
                EventKind::Cc {
                    channel: 0,
                    cc: cc::MOD_WHEEL,
                    value: 0.5,
                },
            ),
            ev(
                3,
                EventKind::PitchBend {
                    channel: 2,
                    value: 0.25,
                },
            ),
            ev(
                4,
                EventKind::Pressure {
                    channel: 0,
                    value: 0.75,
                },
            ),
        ] {
            assert!(held.translate(&e, &mut out, &mut expr));
        }
        assert_eq!(
            expr.window(0, 8),
            [
                Expression::new(1, 0, ExpressionKind::Cc { cc: 64, value: 1.0 }),
                Expression::new(2, 0, ExpressionKind::Cc { cc: 1, value: 0.5 }),
                Expression::new(3, 2, ExpressionKind::PitchBend(0.25)),
                Expression::new(4, 0, ExpressionKind::Pressure(0.75)),
            ]
        );
        expr.clear();
        held.translate(&ev(6, EventKind::AllNotesOff), &mut out, &mut expr);
        assert_eq!(
            expr.window(0, 8),
            [
                Expression::new(6, 0, ExpressionKind::Cc { cc: 64, value: 0.0 }),
                Expression::new(6, 2, ExpressionKind::PitchBend(0.0)),
            ],
            "the mod wheel keeps its value"
        );
        expr.clear();
        held.translate(&ev(0, EventKind::AllNotesOff), &mut out, &mut expr);
        assert!(expr.window(0, 8).is_empty(), "reset once");
    }
}
