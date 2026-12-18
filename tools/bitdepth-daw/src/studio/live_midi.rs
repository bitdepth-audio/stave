//! Live MIDI from controllers: notes, expression (control changes,
//! pitch bend, aftertouch) and per-note expression (MPE, MIDI 2.0) play
//! the MIDI tracks that monitor their source's input (In always; Auto
//! while armed, or on the selected track with none armed, as in
//! Ableton), and while recording, notes with their pitch, timbre and
//! pressure curves, the sustain pedal, mod wheel, pitch bend and
//! aftertouch are written into a take that becomes a clip at the start
//! marker when the transport stops.
//!
//! Each message carries its source's timestamp, and a recorded message
//! lands on the song frame that was playing when it was played (the
//! engine's clock), not on the moment the studio read it.

use std::collections::{HashMap, HashSet};

use bitdepth_engine::EventKind;

use super::{Shared, Studio};
use crate::note_expr::{NoteCurve, NoteExprKind};
use crate::session::{Expr, ExprKind, Kind, Monitor, Note};

/// A controller message, as the delivery thread hands it over.
#[derive(Clone, Copy, Debug)]
pub struct MidiIn {
    pub msg: Msg,
    /// The source's ID (`bitdepth_midi::Source::id`).
    pub source: u32,
    /// When it was played: nanoseconds on the audio device's host clock,
    /// where the engine's clock places each cycle.
    pub time: u64,
}

/// What a controller sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Msg {
    /// A note starts or ends. `id` is the source's for this note (its
    /// per-note expression names it); `tuning` is MIDI 2.0's pitch
    /// attribute, semitones from `key`.
    Note {
        on: bool,
        key: u8,
        velocity: f32,
        tuning: f32,
        id: i32,
    },
    /// A control change, pitch bend or aftertouch moved to `value`
    /// (see [`Expr::value`]).
    Expr { kind: ExprKind, value: f32 },
    /// One note's own pitch, timbre or pressure moved (MPE's member
    /// channel bend, CC74 and pressure, or MIDI 2.0 per-note messages).
    NoteExpr {
        id: i32,
        key: u8,
        kind: NoteExprKind,
        value: f32,
    },
}

impl Msg {
    /// A decoded controller event as the DAW plays it: notes, control
    /// changes, pitch bend, channel pressure and per-note pitch, timbre
    /// and pressure (the DAW plays every note on channel 0; ids keep
    /// them apart); `None` for anything else.
    pub fn from_event(event: stave_core::EventKind) -> Option<Self> {
        use stave_core::{EventKind as E, ExpressionKind as X, NoteExpressionKind as N, NoteKind};
        let key = |k: i16| u8::try_from(k).ok().filter(|k| *k < 128);
        Some(match event {
            E::Note(n) => Msg::Note {
                on: n.kind == NoteKind::On,
                key: key(n.key)?,
                velocity: n.velocity as f32,
                tuning: n.tuning,
                id: n.note_id,
            },
            E::Expression(x) => match x.kind {
                X::Cc { cc, value } => Msg::Expr {
                    kind: ExprKind::Cc(cc),
                    value: value as f32,
                },
                X::PitchBend(value) => Msg::Expr {
                    kind: ExprKind::PitchBend,
                    value: value as f32,
                },
                X::Pressure(value) => Msg::Expr {
                    kind: ExprKind::Pressure,
                    value: value as f32,
                },
            },
            E::NoteExpression(x) => Msg::NoteExpr {
                id: x.note.note_id,
                key: key(x.note.key)?,
                kind: match x.kind {
                    N::Pitch => NoteExprKind::Pitch,
                    N::Timbre => NoteExprKind::Timbre,
                    N::Pressure => NoteExprKind::Pressure,
                    _ => return None,
                },
                value: x.value,
            },
            _ => return None,
        })
    }
}

/// A note being recorded: where it started and its curves so far.
#[derive(Clone, Debug)]
struct Held {
    key: u8,
    beat: f64,
    velocity: f32,
    tuning: f32,
    /// `[beat from the note's start, value]` per kind, as played.
    curves: [Vec<[f32; 2]>; 3],
}

impl Held {
    /// The note it recorded, ending at `beat`, its curves thinned.
    fn note(self, beat: f64) -> Note {
        let mut n = Note::new(
            self.beat,
            (beat - self.beat).max(0.01),
            self.key,
            self.velocity,
        );
        n.tuning = self.tuning;
        for (kind, points) in NoteExprKind::ALL.into_iter().zip(self.curves) {
            if points.is_empty() {
                continue;
            }
            let mut c = NoteCurve { kind, points };
            c.tidy();
            c.thin();
            n.expression.push(c);
        }
        n
    }
}

/// Notes and expression being recorded, per MIDI track, in beats from the
/// take's start.
#[derive(Default)]
pub struct MidiTake {
    start: f64,
    notes: HashMap<u32, Vec<Note>>,
    /// By track and live note id.
    held: HashMap<(u32, i32), Held>,
    expression: HashMap<u32, Vec<Expr>>,
}

/// Live note ids: a controller's note ids are its own, so each note
/// that comes in gets one of the DAW's, above 2^30 (the sequencer's
/// are below), kept until its note-off.
#[derive(Default)]
pub struct LiveIds {
    next: u32,
    by_source: HashMap<(u32, i32), i32>,
}

impl LiveIds {
    fn start(&mut self, source: u32, id: i32) -> i32 {
        self.next = self.next.wrapping_add(1);
        let live = (0x4000_0000 | (self.next & 0x3FFF_FFFF)) as i32;
        self.by_source.insert((source, id), live);
        live
    }
    fn get(&self, source: u32, id: i32) -> Option<i32> {
        self.by_source.get(&(source, id)).copied()
    }
    fn end(&mut self, source: u32, id: i32) -> Option<i32> {
        self.by_source.remove(&(source, id))
    }
}

impl Studio {
    /// The MIDI tracks `source` plays now, with their instrument's node:
    /// tracks taking it (all sources, or this one by name) that monitor
    /// it — In always, Auto when armed or, with no MIDI track armed,
    /// when selected; Off never.
    fn midi_targets(&self, source: u32) -> Vec<(u32, bitdepth_engine::NodeId)> {
        let name = self.midi_source_name(source);
        let takes = |t: &&crate::session::Track| {
            t.kind == Kind::Midi
                && !t.inserts.is_empty()
                && t.midi_input.as_deref().is_none_or(|n| Some(n) == name)
        };
        let any_armed = self.session.tracks.iter().filter(takes).any(|t| t.arm);
        self.session
            .tracks
            .iter()
            .filter(takes)
            .filter(|t| match t.monitor {
                Monitor::In => true,
                Monitor::Off => false,
                Monitor::Auto => t.arm || (!any_armed && Some(t.id) == self.selected),
            })
            .map(|t| (t.id, crate::graph::plugin(t.inserts[0].uid)))
            .collect()
    }

    /// The armed MIDI tracks that record `source`.
    fn midi_recorders(&self, source: u32) -> Vec<u32> {
        let name = self.midi_source_name(source);
        self.session
            .tracks
            .iter()
            .filter(|t| t.kind == Kind::Midi && t.arm)
            .filter(|t| t.midi_input.as_deref().is_none_or(|n| Some(n) == name))
            .map(|t| t.id)
            .collect()
    }

    /// Start a MIDI take (with the transport, when recording starts).
    pub(super) fn begin_midi_take(&mut self) {
        self.midi_take = Some(MidiTake {
            start: self.session.transport.start,
            ..MidiTake::default()
        });
    }

    /// End the MIDI take: each armed MIDI track that got notes or
    /// expression gets a clip at the take's start, as long as the take ran.
    pub(super) fn end_midi_take(&mut self, stop_beat: f64) {
        let Some(mut take) = self.midi_take.take() else {
            return;
        };
        for ((track, _), held) in take.held.drain() {
            let end = stop_beat - take.start;
            take.notes.entry(track).or_default().push(held.note(end));
        }
        let beats = (stop_beat - take.start).max(0.25);
        let mut tracks: Vec<u32> = take
            .notes
            .keys()
            .chain(take.expression.keys())
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        tracks.sort_unstable();
        for track in tracks {
            let Some(ti) = self.session.tracks.iter().position(|t| t.id == track) else {
                continue;
            };
            self.session.next_clip += 1;
            let n = self.session.tracks[ti].clips.len() + 1;
            let name = format!("{} {n}", self.session.tracks[ti].name);
            let clip = crate::session::Clip {
                id: self.session.next_clip,
                name,
                file: String::new(),
                start: take.start,
                offset: 0.0,
                length: beats,
                fade_in: 0.0,
                fade_out: 0.0,
                notes: super::midi::tidy(take.notes.remove(&track).unwrap_or_default()).into(),
                expression: super::midi::tidy_expression(
                    take.expression.remove(&track).unwrap_or_default(),
                ),
                transpose: 0,
                detune: 0,
            };
            self.place(ti, clip);
        }
    }

    /// Play `msgs` on the tracks that monitor their source and, while
    /// recording, add them to the take; `beat_of` places a host time on
    /// the song (beats). True if a mapped knob turned.
    fn midi_in(&mut self, msgs: &[MidiIn], beat_of: &dyn Fn(u64) -> f64) -> bool {
        let recording = self.activity.is_recording();
        let mut turned = false;
        for m in msgs {
            if !self.midi_source_enabled(m.source) {
                continue;
            }
            if let Msg::Expr {
                kind: ExprKind::Cc(cc),
                value,
            } = m.msg
            {
                let mapped: Vec<_> = self
                    .session
                    .knobs
                    .iter()
                    .filter(|k| k.cc == cc)
                    .copied()
                    .collect();
                if !mapped.is_empty() {
                    let mut moved = Vec::new();
                    for k in mapped {
                        if k.fader {
                            // A group fader: the track's own volume (no undo step per tick).
                            if let Some(t) = self.session.tracks.iter_mut().find(|t| t.id == k.uid)
                            {
                                t.volume_db = crate::automation::volume_db(k.value(value));
                                moved.push(k.uid);
                            }
                        } else {
                            self.views
                                .sets
                                .push((k.uid, k.index, f64::from(k.value(value))));
                        }
                    }
                    if !moved.is_empty() {
                        // Only the moved faders reach the engine (a controller sends a
                        // stream of these; refreshing every fader and send per message
                        // was thousands of engine events a second).
                        self.push_track_faders(&moved);
                        self.save();
                    }
                    turned = true;
                    continue;
                }
            }
            // The DAW's own note id for a note (fresh at its note-on).
            let id = match m.msg {
                Msg::Note { on: true, id, .. } => Some(self.live_ids.start(m.source, id)),
                Msg::Note { on: false, id, .. } => self.live_ids.end(m.source, id),
                Msg::NoteExpr { id, .. } => self.live_ids.get(m.source, id),
                Msg::Expr { .. } => None,
            };
            let event = match m.msg {
                Msg::Note {
                    on: true,
                    key,
                    velocity,
                    tuning,
                    ..
                } => id.map(|id| EventKind::NoteOn {
                    channel: 0,
                    key,
                    velocity,
                    tuning,
                    id,
                }),
                Msg::Note {
                    on: false,
                    key,
                    velocity,
                    ..
                } => id.map(|id| EventKind::NoteOff {
                    channel: 0,
                    key,
                    velocity,
                    id,
                }),
                Msg::NoteExpr {
                    key, kind, value, ..
                } => id.map(|id| EventKind::NoteExpr {
                    id,
                    channel: 0,
                    key,
                    kind: kind.engine(),
                    value: kind.clamp(value),
                }),
                Msg::Expr { kind, value } => Some(kind.event(value)),
            };
            if let Some(event) = event {
                let targets = self.midi_targets(m.source);
                if let Msg::Note { on, key, .. } = m.msg {
                    let mut notes_changed = false;
                    for &(track_id, _) in &targets {
                        if on {
                            notes_changed |= self.live_notes.insert((track_id, key));
                        } else {
                            notes_changed |= self.live_notes.remove(&(track_id, key));
                        }
                    }
                    if notes_changed {
                        self.notify();
                    }
                }
                if let Some(rig) = self.rig.as_mut() {
                    for (_, node) in targets {
                        match m.msg {
                            Msg::Expr { kind, value } => rig.play_expr(node, kind, value),
                            _ => rig.play_now(node, event),
                        }
                    }
                }
            }
            let Some(start) = self
                .midi_take
                .as_ref()
                .filter(|_| recording)
                .map(|t| t.start)
            else {
                continue;
            };
            let beat = beat_of(m.time) - start;
            let recorders = self.midi_recorders(m.source);
            let Some(take) = self.midi_take.as_mut() else {
                continue;
            };
            for track in recorders {
                match (m.msg, id) {
                    (
                        Msg::Note {
                            on: true,
                            key,
                            velocity,
                            tuning,
                            ..
                        },
                        Some(id),
                    ) => {
                        take.held.insert(
                            (track, id),
                            Held {
                                key,
                                beat: beat.max(0.0),
                                velocity,
                                tuning,
                                curves: Default::default(),
                            },
                        );
                    }
                    (Msg::Note { on: false, .. }, Some(id)) => {
                        if let Some(held) = take.held.remove(&(track, id)) {
                            take.notes.entry(track).or_default().push(held.note(beat));
                        }
                    }
                    (Msg::NoteExpr { kind, value, .. }, Some(id)) => {
                        if let Some(held) = take.held.get_mut(&(track, id)) {
                            let at = (beat - held.beat).max(0.0) as f32;
                            held.curves[kind as usize].push([at, kind.clamp(value)]);
                        }
                    }
                    (Msg::Expr { kind, value }, _) if kind.recorded() => {
                        take.expression.entry(track).or_default().push(Expr {
                            beat: beat.max(0.0),
                            kind,
                            value,
                        });
                    }
                    _ => {}
                }
            }
        }
        turned
    }
}

/// Play (and, while recording, record) controller messages, each placed
/// on the song by its timestamp through the engine's clock.
pub fn midi_in(st: &Shared, msgs: &[MidiIn]) {
    if msgs.is_empty() {
        return;
    }
    let mut s = crate::studio::lock(st);
    let beat_now = s.beat();
    let tempo = s.session.transport.tempo;
    let clock = s.rig.as_ref().map(|r| (r.clock(), r.block().0));
    let beat_of = move |time: u64| match &clock {
        Some((clock, rate)) => clock
            .anchor()
            .map_or(beat_now, |a| a.frame_at(time, *rate) / rate * tempo / 60.0),
        None => beat_now,
    };
    if s.midi_in(msgs, &beat_of) {
        s.serve_plugin_views();
    }
}

/// Audition a single live note on a MIDI track's instrument (off the audio thread).
pub fn audition_note(st: &Shared, track: u32, key: u8, on: bool) {
    let mut s = crate::studio::lock(st);
    let changed = if on {
        s.live_notes.insert((track, key))
    } else {
        s.live_notes.remove(&(track, key))
    };
    if changed {
        s.notify();
    }
    let Some(uid) = s
        .session
        .tracks
        .iter()
        .find(|t| t.id == track && t.kind == Kind::Midi)
        .and_then(|t| t.inserts.first().map(|i| i.uid))
    else {
        return;
    };
    let source = track ^ 0x8000_0000;
    let raw_id = i32::from(key);
    let event = if on {
        let id = s.live_ids.start(source, raw_id);
        EventKind::NoteOn {
            channel: 0,
            key,
            velocity: 0.82,
            tuning: 0.0,
            id,
        }
    } else {
        let id = s.live_ids.end(source, raw_id).unwrap_or(-1);
        EventKind::NoteOff {
            channel: 0,
            key,
            velocity: 0.0,
            id,
        }
    };
    if let Some(rig) = s.rig.as_mut() {
        rig.play_now(crate::graph::plugin(uid), event);
    }
}

/// Map control change `cc` to parameter `index` of insert `uid`, or (with
/// no `uid`) clear what `cc` drives. One knob may drive several parameters.
pub fn set_knob(st: &Shared, cc: u8, target: Option<(u32, u32)>) -> Result<(), String> {
    set_knob_ranged(
        st,
        cc,
        target.map(|(uid, index)| crate::session::Knob {
            cc,
            uid,
            index,
            fader: false,
            lo: 0,
            hi: 1000,
        }),
    )
}

/// Map `cc` as `knob` describes (a plugin parameter or a track's fader, over
/// part of its range), or clear what `cc` drives.
pub fn set_knob_ranged(
    st: &Shared,
    cc: u8,
    knob: Option<crate::session::Knob>,
) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    match knob {
        Some(k) => {
            let exists = if k.fader {
                s.session.tracks.iter().any(|t| t.id == k.uid)
            } else {
                s.has_insert(k.uid)
            };
            if !exists {
                return Err(format!(
                    "no {} {}",
                    if k.fader { "track" } else { "plugin" },
                    k.uid
                ));
            }
            s.session.knobs.retain(|o| {
                !(o.cc == k.cc && o.uid == k.uid && o.index == k.index && o.fader == k.fader)
            });
            s.session.knobs.push(k);
        }
        None => s.session.knobs.retain(|k| k.cc != cc),
    }
    s.save();
    Ok(())
}

/// The knob map, for the API.
pub fn knobs(st: &Shared) -> Vec<crate::session::Knob> {
    crate::studio::lock(st).session.knobs.clone()
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_mapped_knob_sets_its_parameter_and_is_not_played() {
        let mut s = crate::studio::Studio::empty(std::env::temp_dir());
        s.session.knobs.push(crate::session::Knob {
            cc: 13,
            uid: 7,
            index: 2,
            fader: false,
            lo: 0,
            hi: 1000,
        });
        let turned = s.midi_in(
            &[MidiIn {
                msg: Msg::Expr {
                    kind: ExprKind::Cc(13),
                    value: 0.5,
                },
                source: 1,
                time: 0,
            }],
            &|_| 0.0,
        );
        assert!(turned);
        assert_eq!(s.views.sets, vec![(7, 2, 0.5)]);
        let other = s.midi_in(
            &[MidiIn {
                msg: Msg::Expr {
                    kind: ExprKind::Cc(14),
                    value: 0.5,
                },
                source: 1,
                time: 0,
            }],
            &|_| 0.0,
        );
        assert!(!other, "an unmapped knob is played as before");
    }

    #[test]
    fn a_group_fader_moves_its_track_over_its_range_and_a_ranged_knob_scales() {
        let mut s = crate::studio::Studio::empty(std::env::temp_dir());
        let id = s.add(crate::session::Kind::Return);
        // lo 0 (silence) .. hi 0.909 (0 dB): a fader that tops out at unity.
        s.session.knobs.push(crate::session::Knob {
            cc: 77,
            uid: id,
            index: 0,
            fader: true,
            lo: 0,
            hi: 909,
        });
        s.session.knobs.push(crate::session::Knob {
            cc: 49,
            uid: 7,
            index: 1,
            fader: false,
            lo: 200,
            hi: 600,
        });
        let cc = |n: u8, v: f32| MidiIn {
            msg: Msg::Expr {
                kind: ExprKind::Cc(n),
                value: v,
            },
            source: 1,
            time: 0,
        };
        assert!(s.midi_in(&[cc(77, 1.0)], &|_| 0.0));
        let db = s
            .session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .volume_db;
        assert!(db.abs() < 0.1, "top of the fader is 0 dB, got {db}");
        s.midi_in(&[cc(77, 0.0)], &|_| 0.0);
        assert!(
            s.session
                .tracks
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .volume_db
                <= -60.0,
            "bottom is silence"
        );
        s.midi_in(&[cc(49, 0.5)], &|_| 0.0);
        assert!(
            (s.views.sets.last().unwrap().2 - 0.4).abs() < 1e-6,
            "halfway through 0.2..0.6 is 0.4"
        );
    }

    use super::*;

    #[test]
    fn decoded_events_become_notes_expression_and_per_note_expression() {
        use stave_core::{
            Event, EventKind as E, ExpressionEvent, ExpressionKind as X, NoteEvent,
            NoteExpressionEvent, NoteExpressionKind as N, NoteRef,
        };
        assert_eq!(
            Msg::from_event(E::Note(NoteEvent::on(60, 0.5).with_id(4).with_tuning(0.25))),
            Some(Msg::Note {
                on: true,
                key: 60,
                velocity: 0.5,
                tuning: 0.25,
                id: 4
            })
        );
        assert_eq!(
            Msg::from_event(E::Expression(ExpressionEvent::new(X::Cc {
                cc: 64,
                value: 1.0
            }))),
            Some(Msg::Expr {
                kind: ExprKind::SUSTAIN,
                value: 1.0
            })
        );
        assert_eq!(
            Msg::from_event(E::NoteExpression(NoteExpressionEvent::new(
                NoteRef {
                    note_id: 4,
                    channel: 2,
                    key: 60
                },
                N::Timbre,
                0.75
            ))),
            Some(Msg::NoteExpr {
                id: 4,
                key: 60,
                kind: NoteExprKind::Timbre,
                value: 0.75
            })
        );
        let pan = Event::note_expression(0, NoteRef::id(4), N::Pan, 0.5);
        assert_eq!(
            Msg::from_event(pan.kind),
            None,
            "kinds Bloom does not store"
        );
    }

    #[test]
    fn a_take_records_notes_with_their_curves_at_their_timestamps() {
        let mut s = Studio::empty(
            std::env::temp_dir().join(format!("bitdepth-midi-take-{}", std::process::id())),
        );
        let track = s.add(Kind::Midi);
        s.session
            .tracks
            .iter_mut()
            .for_each(|t| t.arm = t.id == track);
        s.session.transport.start = 4.0;
        s.apply_checked(crate::studio::ActivityEvent::Record);
        s.begin_midi_take();
        // Host time is beats × 1000 here: the read time (when the studio
        // drained them) never matters, only the timestamp.
        let beat_of = |t: u64| t as f64 / 1000.0;
        let at = |beat: f64, msg| MidiIn {
            msg,
            source: 1,
            time: (beat * 1000.0) as u64,
        };
        let pedal = |value| Msg::Expr {
            kind: ExprKind::SUSTAIN,
            value,
        };
        let pitch = |value| Msg::NoteExpr {
            id: 77,
            key: 60,
            kind: NoteExprKind::Pitch,
            value,
        };
        // Delivered in one late batch: each lands on its own beat.
        let batch = [
            at(4.5, pedal(1.0)),
            at(
                5.0,
                Msg::Note {
                    on: true,
                    key: 60,
                    velocity: 0.8,
                    tuning: 0.0,
                    id: 77,
                },
            ),
            at(5.0, pitch(0.0)),
            at(5.1, pitch(0.5)),
            at(5.2, pitch(1.0)),
            at(5.3, pitch(1.5)),
            at(5.4, pitch(2.0)),
            at(
                5.2,
                Msg::Expr {
                    kind: ExprKind::Cc(7),
                    value: 0.3,
                },
            ), // live only
            at(
                5.5,
                Msg::Note {
                    on: false,
                    key: 60,
                    velocity: 0.0,
                    tuning: 0.0,
                    id: 77,
                },
            ),
            at(5.6, pitch(9.0)), // after its note-off: not recorded
            at(
                5.75,
                Msg::Expr {
                    kind: ExprKind::PitchBend,
                    value: -0.5,
                },
            ),
            at(7.0, pedal(0.0)),
        ];
        s.midi_in(&batch, &beat_of);
        s.end_midi_take(8.0);
        let clip = s
            .session
            .tracks
            .iter()
            .find(|t| t.id == track)
            .and_then(|t| t.clips.last())
            .expect("a clip");
        assert_eq!(clip.start, 4.0);
        assert_eq!(clip.notes.len(), 1);
        let n = &clip.notes[0];
        assert_eq!((n.beat, n.len, n.key, n.velocity), (1.0, 0.5, 60, 0.8));
        let curve = crate::note_expr::curve(&n.expression, NoteExprKind::Pitch).unwrap();
        assert_eq!(
            curve.points.len(),
            2,
            "a straight ramp thins to its ends: {:?}",
            curve.points
        );
        assert!((curve.value_at(0.2) - 1.0).abs() < 0.01);
        assert_eq!(
            clip.expression,
            [
                Expr {
                    beat: 0.5,
                    kind: ExprKind::SUSTAIN,
                    value: 1.0
                },
                Expr {
                    beat: 1.75,
                    kind: ExprKind::PitchBend,
                    value: -0.5
                },
                Expr {
                    beat: 3.0,
                    kind: ExprKind::SUSTAIN,
                    value: 0.0
                },
            ]
        );
        let json = serde_json::to_string(clip).unwrap();
        let back: crate::session::Clip = serde_json::from_str(&json).unwrap();
        assert_eq!(&back, clip, "expression survives a save");
    }

    #[test]
    fn a_track_takes_its_own_source_and_monitors_as_set() {
        let mut s = Studio::empty(std::env::temp_dir());
        let a = s.add(Kind::Midi);
        let b = s.add(Kind::Midi);
        s.midi_sources = vec![
            super::super::MidiSource {
                id: 10,
                name: "Seaboard".into(),
                ..Default::default()
            },
            super::super::MidiSource {
                id: 11,
                name: "Keys".into(),
                ..Default::default()
            },
        ];
        for t in s.session.tracks.iter_mut() {
            t.arm = true;
            t.midi_input = (t.id == a).then(|| "Seaboard".to_string());
        }
        assert_eq!(s.midi_recorders(10), [a, b], "b takes every source");
        assert_eq!(s.midi_recorders(11), [b]);
        s.prefs.midi.devices.insert(
            "Keys".into(),
            crate::midi_prefs::Device {
                enabled: false,
                mpe: false,
            },
        );
        assert!(!s.midi_source_enabled(11));
        assert!(s.midi_source_enabled(10));
    }
}
