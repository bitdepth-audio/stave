//! Live MIDI from controllers: notes and expression (control changes,
//! pitch bend, aftertouch) play the armed MIDI tracks' instruments (or,
//! with none armed, the selected MIDI track's, as in Ableton), and while
//! recording notes, the sustain pedal, mod wheel, pitch bend and
//! aftertouch are written into a take that becomes a clip at the start
//! marker when the transport stops.
//!
//! Controller delivery runs independently of paint. Timestamp each recorded
//! note against the playhead after the studio lock has been acquired.

use std::collections::{HashMap, HashSet};

use super::{Shared, Studio};
use crate::session::{Expr, ExprKind, Kind, Note};

/// A controller message, as the window hands it over.
#[derive(Clone, Copy, Debug)]
pub struct MidiIn {
    pub msg: Msg,
    /// Seconds since the message arrived.
    pub age: f64,
}

/// What a controller sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Msg {
    Note {
        on: bool,
        key: u8,
        velocity: f32,
    },
    /// A control change, pitch bend or aftertouch moved to `value`
    /// (see [`Expr::value`]).
    Expr {
        kind: ExprKind,
        value: f32,
    },
}

impl Msg {
    /// A controller's MIDI message as the DAW plays it: notes, control
    /// changes, pitch bend and channel pressure (on any channel; the DAW
    /// plays everything on channel 0); `None` for anything else.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_midi(kind: bitdepth_midi::Kind) -> Option<Self> {
        use bitdepth_midi::Kind as K;
        let seven = |v: u8| f32::from(v) / 127.0;
        Some(match kind {
            K::NoteOn { key, vel, .. } => Msg::Note {
                on: true,
                key,
                velocity: seven(vel),
            },
            K::NoteOff { key, vel, .. } => Msg::Note {
                on: false,
                key,
                velocity: seven(vel),
            },
            K::Cc { cc, value, .. } => Msg::Expr {
                kind: ExprKind::Cc(cc),
                value: seven(value),
            },
            K::PitchBend { value, .. } => Msg::Expr {
                kind: ExprKind::PitchBend,
                value: f32::from(value) / 8192.0,
            },
            // Channel pressure: status 0xDn, the pressure in the first data byte.
            K::Other { status, data } if status & 0xF0 == 0xD0 => Msg::Expr {
                kind: ExprKind::Pressure,
                value: seven(data[0]),
            },
            K::Other { .. } => return None,
        })
    }
}

/// Notes and expression being recorded, per MIDI track, in beats from the
/// take's start.
#[derive(Default)]
pub struct MidiTake {
    start: f64,
    notes: HashMap<u32, Vec<Note>>,
    held: HashMap<(u32, u8), (f64, f32)>,
    expression: HashMap<u32, Vec<Expr>>,
}

impl Studio {
    /// The MIDI tracks a controller plays now, with their instrument's uid.
    fn midi_targets(&self) -> Vec<(u32, bitdepth_engine::NodeId)> {
        let playable = |t: &&crate::session::Track| t.kind == Kind::Midi && !t.inserts.is_empty();
        let armed: Vec<(u32, bitdepth_engine::NodeId)> = self
            .session
            .tracks
            .iter()
            .filter(playable)
            .filter(|t| t.arm)
            .map(|t| (t.id, crate::graph::plugin(t.inserts[0].uid)))
            .collect();
        if !armed.is_empty() {
            return armed;
        }
        self.session
            .tracks
            .iter()
            .filter(playable)
            .filter(|t| Some(t.id) == self.selected)
            .map(|t| (t.id, crate::graph::plugin(t.inserts[0].uid)))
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
        for ((track, key), (beat, velocity)) in take.held.drain() {
            take.notes.entry(track).or_default().push(Note {
                beat,
                len: (stop_beat - take.start - beat).max(0.01),
                key,
                velocity,
                ..Default::default()
            });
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

    /// Play `msgs` on the controller's targets and, while recording, add
    /// them to the take; `beat_now` is the song position as they drain.
    /// Play, record and route controller messages; true if a mapped knob turned.
    fn midi_in(&mut self, msgs: &[MidiIn], beat_now: f64) -> bool {
        let targets = self.midi_targets();
        let tempo = self.session.transport.tempo;
        let recording = self.activity.is_recording();
        let armed: Vec<u32> = self
            .session
            .tracks
            .iter()
            .filter(|t| t.kind == Kind::Midi && t.arm)
            .map(|t| t.id)
            .collect();
        let mut turned = false;
        for m in msgs {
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
            if let Some(rig) = self.rig.as_mut() {
                for &(_, uid) in &targets {
                    match m.msg {
                        Msg::Note { on, key, velocity } => rig.play_note(uid, on, key, velocity),
                        Msg::Expr { kind, value } => rig.play_expr(uid, kind, value),
                    }
                }
            }
            let Some(take) = self.midi_take.as_mut().filter(|_| recording) else {
                continue;
            };
            let beat = beat_now - m.age * tempo / 60.0 - take.start;
            for &track in &armed {
                match m.msg {
                    Msg::Note {
                        on: true,
                        key,
                        velocity,
                    } => {
                        take.held.insert((track, key), (beat.max(0.0), velocity));
                    }
                    Msg::Note { on: false, key, .. } => {
                        if let Some((on, velocity)) = take.held.remove(&(track, key)) {
                            take.notes.entry(track).or_default().push(Note {
                                beat: on,
                                len: (beat - on).max(0.01),
                                key,
                                velocity,
                                ..Default::default()
                            });
                        }
                    }
                    Msg::Expr { kind, value } if kind.recorded() => {
                        take.expression.entry(track).or_default().push(Expr {
                            beat: beat.max(0.0),
                            kind,
                            value,
                        });
                    }
                    Msg::Expr { .. } => {}
                }
            }
        }
        turned
    }
}

/// Play (and, while recording, record) controller messages.
pub fn midi_in(st: &Shared, msgs: &[MidiIn]) {
    if msgs.is_empty() {
        return;
    }
    let mut s = crate::studio::lock(st);
    let beat_now = s.beat();
    if s.midi_in(msgs, beat_now) {
        s.serve_plugin_views();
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
                age: 0.0,
            }],
            0.0,
        );
        assert!(turned);
        assert_eq!(s.views.sets, vec![(7, 2, 0.5)]);
        let other = s.midi_in(
            &[MidiIn {
                msg: Msg::Expr {
                    kind: ExprKind::Cc(14),
                    value: 0.5,
                },
                age: 0.0,
            }],
            0.0,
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
            age: 0.0,
        };
        assert!(s.midi_in(&[cc(77, 1.0)], 0.0));
        let db = s
            .session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .volume_db;
        assert!(db.abs() < 0.1, "top of the fader is 0 dB, got {db}");
        s.midi_in(&[cc(77, 0.0)], 0.0);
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
        s.midi_in(&[cc(49, 0.5)], 0.0);
        assert!(
            (s.views.sets.last().unwrap().2 - 0.4).abs() < 1e-6,
            "halfway through 0.2..0.6 is 0.4"
        );
    }

    use super::*;

    #[test]
    fn controller_messages_become_notes_and_expression() {
        use bitdepth_midi::Kind as K;
        assert_eq!(
            Msg::from_midi(K::Cc {
                ch: 3,
                cc: 64,
                value: 127
            }),
            Some(Msg::Expr {
                kind: ExprKind::SUSTAIN,
                value: 1.0
            })
        );
        assert_eq!(
            Msg::from_midi(K::PitchBend {
                ch: 0,
                value: -8192
            }),
            Some(Msg::Expr {
                kind: ExprKind::PitchBend,
                value: -1.0
            })
        );
        assert_eq!(
            Msg::from_midi(K::Other {
                status: 0xD1,
                data: [127, 0]
            }),
            Some(Msg::Expr {
                kind: ExprKind::Pressure,
                value: 1.0
            })
        );
        assert_eq!(
            Msg::from_midi(K::Other {
                status: 0xC0,
                data: [5, 0]
            }),
            None,
            "program change"
        );
        assert_eq!(
            Msg::from_midi(K::NoteOn {
                ch: 0,
                key: 60,
                vel: 127
            }),
            Some(Msg::Note {
                on: true,
                key: 60,
                velocity: 1.0
            })
        );
    }

    #[test]
    fn a_take_records_notes_and_the_sustain_pedal_into_its_clip() {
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
        let at = |msg| [MidiIn { msg, age: 0.0 }];
        let pedal = |value| Msg::Expr {
            kind: ExprKind::SUSTAIN,
            value,
        };
        s.midi_in(&at(pedal(1.0)), 4.5);
        s.midi_in(
            &at(Msg::Note {
                on: true,
                key: 60,
                velocity: 0.8,
            }),
            5.0,
        );
        s.midi_in(
            &at(Msg::Expr {
                kind: ExprKind::Cc(7),
                value: 0.3,
            }),
            5.2,
        ); // live only
        s.midi_in(
            &at(Msg::Note {
                on: false,
                key: 60,
                velocity: 0.0,
            }),
            5.5,
        );
        s.midi_in(
            &at(Msg::Expr {
                kind: ExprKind::PitchBend,
                value: -0.5,
            }),
            5.75,
        );
        s.midi_in(&at(pedal(0.0)), 7.0);
        s.end_midi_take(8.0);
        let clip = s
            .session
            .tracks
            .iter()
            .find(|t| t.id == track)
            .and_then(|t| t.clips.last())
            .expect("a clip");
        assert_eq!(clip.start, 4.0);
        assert_eq!(
            *clip.notes,
            [Note {
                beat: 1.0,
                len: 0.5,
                key: 60,
                velocity: 0.8,
                ..Default::default()
            }]
        );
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
}
