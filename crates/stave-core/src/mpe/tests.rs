use super::*;
use crate::ump::tests::Rng;
use crate::ump::Attribute;

fn run(d: &mut Decoder, bytes: &[[u8; 3]]) -> Vec<Event> {
    let mut out = Vec::new();
    for b in bytes {
        d.midi1(0, b[0], b[1], b[2], &mut |e| out.push(e));
    }
    out
}

fn mpe(members: u8) -> Decoder {
    let mut d = Decoder::new();
    run(
        &mut d,
        &[[0xB0, 101, 0], [0xB0, 100, 6], [0xB0, 6, members]],
    );
    d
}

/// The note expressions in `events`, as (id, kind, value).
fn expressions(events: &[Event]) -> Vec<(i32, NoteExpressionKind, f32)> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::NoteExpression(x) => Some((x.note.note_id, x.kind, x.value)),
            _ => None,
        })
        .collect()
}

fn notes(events: &[Event]) -> Vec<(NoteKind, i16, i16, i32)> {
    events
        .iter()
        .filter_map(|e| e.as_note().map(|n| (n.kind, n.channel, n.key, n.note_id)))
        .collect()
}

fn ump2(d: &mut Decoder, m: Message, ch: u8) -> Vec<Event> {
    let mut out = Vec::new();
    d.message(
        0,
        &ChannelVoice {
            group: 0,
            channel: ch,
            message: m,
        },
        &mut |e| out.push(e),
    );
    out
}

#[test]
fn plain_midi_reads_as_it_always_has() {
    // No MCM: every channel message but notes is the channel expression
    // Event::from_midi makes, bit for bit; notes the same apart from
    // their new ids.
    let mut d = Decoder::new();
    for status in [0xB0u8, 0xD0, 0xE0, 0x90, 0x80] {
        for ch in 0..16u8 {
            for d1 in 0..128u8 {
                for d2 in [0u8, 1, 63, 64, 65, 126, 127] {
                    if status == 0xB0 && matches!(d1, 120 | 123) {
                        continue;
                    }
                    // CC 88 is held as a possible high-resolution
                    // velocity prefix until the next channel message.
                    if status == 0xB0 && d1 == 88 {
                        continue;
                    }
                    let got = run(&mut d, &[[status | ch, d1, d2]]);
                    let want = Event::from_midi(0, status | ch, d1, d2);
                    match (got.as_slice(), want) {
                        ([e], Some(w)) => {
                            let mut e = *e;
                            if let EventKind::Note(n) = &mut e.kind {
                                n.note_id = -1;
                            }
                            assert_eq!(e, w, "{:02X?}", [status | ch, d1, d2]);
                        }
                        // A struck-again note on ends the old note first.
                        ([off, on], Some(w)) if status == 0x90 => {
                            assert_eq!(off.as_note().map(|n| n.kind), Some(NoteKind::Off));
                            assert_eq!(
                                on.as_note().map(|n| (n.kind, n.key, n.velocity)),
                                w.as_note().map(|n| (n.kind, n.key, n.velocity))
                            );
                        }
                        (got, want) => {
                            panic!("{:02X?}: {got:?} vs {want:?}", [status | ch, d1, d2])
                        }
                    }
                }
            }
        }
    }
    assert_eq!(d.unsupported(), 0);
}

#[test]
fn high_resolution_velocity_round_trips_through_mpe_midi1() {
    let mut rng = Rng(0x8816_u64);
    let mut encoder = Encoder::new(EncoderConfig::default());
    let mut decoder = Decoder::new();
    let mut worst = 0.0f64;
    for _ in 0..2048 {
        let value = (rng.next() & 0xFFFF) as f64 / 65_535.0;
        let event = Event::note(0, NoteEvent::on(60, value));
        let mut bytes = Vec::new();
        encoder.encode(&event, &mut |b| bytes.push(b));
        let mut decoded = Vec::new();
        for b in bytes {
            decoder.midi1(0, b[0], b[1], b[2], &mut |e| decoded.push(e));
        }
        let actual = decoded
            .iter()
            .find_map(|e| {
                e.as_note()
                    .filter(|n| n.kind == NoteKind::On)
                    .map(|n| n.velocity)
            })
            .unwrap();
        // MIDI note-on velocity zero means note-off, so the bottom
        // 128/16383 of the range reads as that floor.
        let want = value.max(128.0 / 16_383.0);
        worst = worst.max((actual - want).abs());
    }
    // Fourteen bits, not seven: half a 14-bit step at most.
    assert!(
        worst <= 0.5 / 16_383.0 + 1e-12,
        "worst velocity error {worst}"
    );
}

#[test]
fn every_note_gets_its_own_id_even_on_one_key() {
    let mut d = mpe(15);
    let e = run(
        &mut d,
        &[
            [0x91, 60, 100],
            [0x92, 60, 100],
            [0x81, 60, 0],
            [0x91, 60, 90],
        ],
    );
    let ids: Vec<i32> = notes(&e).iter().map(|n| n.3).collect();
    assert_eq!(
        ids,
        [0, 1, 0, 2],
        "two channels' C4s are two notes; the off names the right one"
    );
}

#[test]
fn the_specs_lower_zone_plays_per_note() {
    // MPE 1.0 §2: MCM on channel 1 for 15 members, then a note on
    // member channel 2 bent a whole member range up, CC 74, pressure.
    let mut d = mpe(15);
    assert_eq!(
        (d.members(Zone::Lower), d.member_range(Zone::Lower)),
        (15, 48.0)
    );
    let e = run(
        &mut d,
        &[
            [0x91, 60, 100],
            [0xE1, 0x7F, 0x7F],
            [0xB1, 74, 127],
            [0xD1, 64, 0],
        ],
    );
    assert_eq!(
        expressions(&e),
        [
            (0, NoteExpressionKind::Pitch, 48.0),
            (0, NoteExpressionKind::Timbre, 1.0),
            (0, NoteExpressionKind::Pressure, 64.0 / 127.0)
        ]
    );
    // The master channel's bend is the instrument's channel bend.
    let e = run(&mut d, &[[0xE0, 0, 0]]);
    assert_eq!(
        e[0].kind,
        EventKind::Expression(ExpressionEvent {
            channel: 0,
            kind: ExpressionKind::PitchBend(-1.0)
        })
    );
    // RPN 0 on any member sets the zone's member range; it is not the
    // instrument's business.
    let e = run(
        &mut d,
        &[[0xB5, 101, 0], [0xB5, 100, 0], [0xB5, 6, 24], [0xB5, 38, 0]],
    );
    assert!(e.is_empty(), "member RPN traffic is consumed: {e:?}");
    assert_eq!(d.member_range(Zone::Lower), 24.0);
    let e = run(&mut d, &[[0xE1, 0, 0]]);
    assert_eq!(expressions(&e), [(0, NoteExpressionKind::Pitch, -24.0)]);
}

#[test]
fn a_bend_before_the_note_on_is_the_same_as_one_just_after() {
    let before = run(
        &mut mpe(15),
        &[
            [0xE3, 0, 0x50],
            [0xB3, 74, 30],
            [0xD3, 90, 0],
            [0x93, 64, 80],
        ],
    );
    let after = run(
        &mut mpe(15),
        &[
            [0x93, 64, 80],
            [0xE3, 0, 0x50],
            [0xB3, 74, 30],
            [0xD3, 90, 0],
        ],
    );
    assert_eq!(before, after);
    assert_eq!(expressions(&before).len(), 3);
}

#[test]
fn a_busy_member_channel_moves_every_note_on_it() {
    let mut d = mpe(15);
    let e = run(&mut d, &[[0x91, 60, 100], [0x91, 64, 100], [0xD1, 127, 0]]);
    assert_eq!(
        expressions(&e),
        [
            (0, NoteExpressionKind::Pressure, 1.0),
            (1, NoteExpressionKind::Pressure, 1.0)
        ]
    );
    // A new note on the channel starts from its pressure and detaches
    // the released notes.
    let e = run(
        &mut d,
        &[[0x81, 60, 0], [0x81, 64, 0], [0x91, 67, 100], [0xD1, 0, 0]],
    );
    assert_eq!(
        expressions(&e),
        [
            (2, NoteExpressionKind::Pressure, 1.0),
            (2, NoteExpressionKind::Pressure, 0.0)
        ]
    );
}

#[test]
fn reconfiguring_a_zone_mid_stream_releases_its_notes_and_resets_ranges() {
    let mut d = mpe(15);
    run(&mut d, &[[0xB4, 101, 0], [0xB4, 100, 0], [0xB4, 6, 12]]);
    assert_eq!(d.member_range(Zone::Lower), 12.0);
    let e = run(&mut d, &[[0x91, 60, 100], [0x9A, 62, 100]]);
    assert_eq!(notes(&e).len(), 2);
    // The upper zone takes 6 channels: the lower shrinks to 8. Channel
    // 11 changed zones, so its note ends; channel 2 kept its role.
    let e = run(&mut d, &[[0xBF, 101, 0], [0xBF, 100, 6], [0xBF, 6, 6]]);
    assert_eq!(notes(&e), [(NoteKind::Off, 10, 62, 1)]);
    assert_eq!((d.members(Zone::Lower), d.members(Zone::Upper)), (8, 6));
    // The lower zone was not reconfigured: its range stands.
    assert_eq!(d.member_range(Zone::Lower), 12.0);
    // Reconfiguring it resets the range and sends the master's 2.
    let e = run(&mut d, &[[0xB0, 101, 0], [0xB0, 100, 6], [0xB0, 6, 3]]);
    assert_eq!(d.member_range(Zone::Lower), 48.0);
    let mut x = crate::Expression::new();
    for ev in &e {
        if let EventKind::Expression(ev) = ev.kind {
            x.apply(&ev, |_| {});
        }
    }
    assert_eq!(x.bend_range(), Some(2.0));
    // MCM 0 ends MPE on the zone: channel 2 is plain again.
    run(&mut d, &[[0xB0, 101, 0], [0xB0, 100, 6], [0xB0, 6, 0]]);
    let e = run(&mut d, &[[0x91, 60, 100], [0xD1, 127, 0]]);
    assert!(matches!(e[1].kind, EventKind::Expression(_)));
}

#[test]
fn midi2_per_note_messages_name_their_note() {
    let mut d = Decoder::new();
    // A note on at 60.5 semitones (pitch 7.9), full 16-bit velocity.
    let e = ump2(
        &mut d,
        Message::NoteOn {
            key: 60,
            velocity: 0xFFFF,
            attribute: Attribute::Pitch(60 << 9 | 256),
        },
        2,
    );
    let on = e[0].as_note().unwrap();
    assert_eq!((on.tuning, on.velocity, on.note_id), (0.5, 1.0, 0));
    let e = ump2(
        &mut d,
        Message::NoteOn {
            key: 60,
            velocity: 0x8000,
            attribute: Attribute::None,
        },
        3,
    );
    assert_eq!(
        e[0].as_note().unwrap().velocity,
        0x8000 as f64 / 65535.0,
        "16-bit velocity, exactly"
    );
    // Per-note bend at the default 48, then after RPN 0/7 = 12.
    assert_eq!(
        expressions(&ump2(
            &mut d,
            Message::PerNotePitchBend {
                key: 60,
                value: 0xFFFF_FFFF
            },
            2
        )),
        [(0, NoteExpressionKind::Pitch, 48.0)]
    );
    ump2(
        &mut d,
        Message::Registered {
            bank: 0,
            index: 7,
            value: 12 << 25,
        },
        2,
    );
    assert_eq!(
        expressions(&ump2(
            &mut d,
            Message::PerNotePitchBend { key: 60, value: 0 },
            2
        )),
        [(0, NoteExpressionKind::Pitch, -12.0)]
    );
    // Absolute pitch 7.25 is relative to the note's own: 62 is 1.5 from
    // 60.5, and the per-note bend still adds.
    let e = ump2(
        &mut d,
        Message::RegisteredPerNote {
            key: 60,
            index: 3,
            value: 62 << 25,
        },
        2,
    );
    assert_eq!(
        expressions(&e),
        [(0, NoteExpressionKind::Pitch, 1.5 - 12.0)]
    );
    assert_eq!(
        expressions(&ump2(
            &mut d,
            Message::AssignablePerNote {
                key: 60,
                index: 74,
                value: u32::MAX
            },
            2
        )),
        [(0, NoteExpressionKind::Timbre, 1.0)]
    );
    assert_eq!(
        expressions(&ump2(
            &mut d,
            Message::PolyPressure { key: 60, value: 0 },
            3
        )),
        [(1, NoteExpressionKind::Pressure, 0.0)]
    );
    // Reset: the key's per-note pitch back to the note's own.
    assert_eq!(
        expressions(&ump2(
            &mut d,
            Message::PerNoteManagement {
                key: 60,
                detach: false,
                reset: true
            },
            2
        )),
        [(0, NoteExpressionKind::Pitch, 0.0)]
    );
    // Detach: released or not, the note no longer answers; its off
    // still ends it.
    ump2(
        &mut d,
        Message::PerNoteManagement {
            key: 60,
            detach: true,
            reset: false,
        },
        2,
    );
    assert!(ump2(&mut d, Message::PolyPressure { key: 60, value: 7 }, 2).is_empty());
    assert_eq!(
        notes(&ump2(
            &mut d,
            Message::NoteOff {
                key: 60,
                velocity: 0,
                attribute: Attribute::None
            },
            2
        )),
        [(NoteKind::Off, 2, 60, 0)]
    );
    assert_eq!(d.unsupported(), 0);
    // A per-note controller with nowhere to go is counted.
    ump2(
        &mut d,
        Message::AssignablePerNote {
            key: 60,
            index: 1,
            value: 0,
        },
        3,
    );
    ump2(
        &mut d,
        Message::Assignable {
            bank: 1,
            index: 2,
            value: 0,
        },
        3,
    );
    assert_eq!(d.take_unsupported(), 2);
}

#[test]
fn all_notes_off_on_a_master_chokes_its_zone() {
    let mut d = mpe(4);
    let e = run(
        &mut d,
        &[
            [0x91, 60, 100],
            [0x92, 61, 100],
            [0x86, 62, 0],
            [0x96, 62, 100],
            [0xB0, 123, 0],
        ],
    );
    let chokes: Vec<_> = notes(&e)
        .into_iter()
        .filter(|n| n.0 == NoteKind::Choke)
        .collect();
    assert_eq!(
        chokes,
        [(NoteKind::Choke, 1, 60, 0), (NoteKind::Choke, 2, 61, 1)],
        "channel 7 is not in the 4-member zone"
    );
}

/// A random MIDI stream: notes, bends, CC 74, pressure, RPNs and MCMs
/// over all channels, MIDI 1.0 and 2.0 mixed.
fn random_stream(r: &mut Rng, d: &mut Decoder, steps: usize, out: &mut Vec<Event>) {
    for _ in 0..steps {
        let ch = r.below(16) as u8;
        let key = 48 + r.below(8) as u8;
        let v = r.below(128) as u8;
        let mut push = |e| out.push(e);
        match r.below(14) {
            0..=2 => d.midi1(0, 0x90 | ch, key, v, &mut push),
            3..=4 => d.midi1(0, 0x80 | ch, key, v, &mut push),
            5 => d.midi1(0, 0xE0 | ch, v, r.below(128) as u8, &mut push),
            6 => d.midi1(
                0,
                0xB0 | ch,
                [74, 64, 1, 120, 123, 6, 38, 100, 101][r.below(9) as usize],
                v,
                &mut push,
            ),
            7 => d.midi1(0, 0xD0 | ch, v, 0, &mut push),
            8 => d.midi1(0, 0xA0 | ch, key, v, &mut push),
            9 => {
                let zone = if r.below(2) == 0 {
                    Zone::Lower
                } else {
                    Zone::Upper
                };
                d.configure(0, zone, r.below(16) as u8, &mut push);
            }
            10 => {
                let w = r.next() as u32;
                let m = [
                    Message::PerNotePitchBend { key, value: w },
                    Message::RegisteredPerNote {
                        key,
                        index: 3,
                        value: w,
                    },
                    Message::AssignablePerNote {
                        key,
                        index: 74,
                        value: w,
                    },
                    Message::PerNoteManagement {
                        key,
                        detach: w & 1 != 0,
                        reset: w & 2 != 0,
                    },
                    Message::NoteOn {
                        key,
                        velocity: w as u16,
                        attribute: Attribute::Pitch(w as u16),
                    },
                ][r.below(5) as usize];
                d.message(
                    0,
                    &ChannelVoice {
                        group: 0,
                        channel: ch,
                        message: m,
                    },
                    &mut push,
                );
            }
            _ => d.midi1(
                0,
                0xB0 | if r.below(2) == 0 { 0 } else { 15 },
                [101, 100, 6][r.below(3) as usize],
                [0, 6, r.below(16) as u8][r.below(3) as usize],
                &mut push,
            ),
        }
    }
    d.release_all(0, &mut |e| out.push(e));
}

#[test]
fn random_streams_keep_every_note_accounted_for() {
    for seed in 0..400 {
        let mut r = Rng(seed);
        let mut d = Decoder::new();
        let mut out = Vec::new();
        random_stream(&mut r, &mut d, 600, &mut out);
        // Per id: on, then exactly one off (a choke may end it instead,
        // or follow its off while it rang); nothing after a choke, and
        // nothing names an id that never began.
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum S {
            Held,
            Released,
            Gone,
        }
        let mut state = std::collections::HashMap::new();
        for (i, e) in out.iter().enumerate() {
            let at = format!("seed {seed}, event {i}: {e:?}");
            match e.kind {
                EventKind::Note(n) if n.note_id >= 0 => {
                    let s = state.get(&n.note_id).copied();
                    let next = match (n.kind, s) {
                        (NoteKind::On, None) => S::Held,
                        (NoteKind::Off, Some(S::Held)) => S::Released,
                        (NoteKind::Choke, Some(S::Held | S::Released)) => S::Gone,
                        _ => panic!("{at}: from {s:?}"),
                    };
                    state.insert(n.note_id, next);
                }
                EventKind::Note(n) => assert_eq!(
                    n.kind,
                    NoteKind::Off,
                    "{at}: only an off of an unknown note goes by key"
                ),
                EventKind::NoteExpression(x) => {
                    assert!(
                        matches!(state.get(&x.note.note_id), Some(S::Held | S::Released)),
                        "{at}: names no sounding note"
                    );
                    assert!(x.value.is_finite(), "{at}");
                }
                _ => {}
            }
        }
        assert!(
            state.values().all(|s| *s != S::Held),
            "seed {seed}: a note never ended"
        );
    }
}

#[test]
fn the_encoder_starts_a_zone_the_decoder_reads() {
    let mut bytes = Vec::new();
    Encoder::new(EncoderConfig {
        members: 7,
        bend_range: 24.5,
    })
    .start(&mut |b| bytes.push(b));
    let mut d = Decoder::new();
    run(&mut d, &bytes);
    assert_eq!(
        (d.members(Zone::Lower), d.member_range(Zone::Lower)),
        (7, 24.5)
    );
}

/// Each note's tuning, Pitch, timbre and pressure (unset values at
/// rest), in the order the note ons came.
#[derive(Default)]
struct Played {
    order: Vec<i32>,
    held: Vec<bool>,
    /// Tuning, Pitch, timbre, pressure.
    values: Vec<[f32; 4]>,
}

impl Played {
    fn play(&mut self, e: &Event) {
        let slot = |s: &Self, id: i32| s.order.iter().position(|&o| o == id);
        match e.kind {
            EventKind::Note(n) if n.kind == NoteKind::On => {
                self.order.push(n.note_id);
                self.held.push(true);
                self.values.push([n.tuning, 0.0, 0.0, 0.0]);
            }
            EventKind::Note(n) => {
                if let Some(i) = slot(self, n.note_id) {
                    self.held[i] = false;
                }
            }
            EventKind::NoteExpression(x) => {
                if let Some(i) = slot(self, x.note.note_id) {
                    let k = match x.kind {
                        NoteExpressionKind::Pitch => 1,
                        NoteExpressionKind::Timbre => 2,
                        _ => 3,
                    };
                    self.values[i][k] = x.value;
                }
            }
            _ => {}
        }
    }
}

#[test]
fn encoding_then_decoding_gives_back_each_held_notes_expression() {
    for seed in 0..300 {
        let mut r = Rng(1000 + seed);
        let range = [48.0f32, 24.0, 96.0][(seed % 3) as usize];
        let mut enc = Encoder::new(EncoderConfig {
            members: 15,
            bend_range: range,
        });
        let mut dec = Decoder::new();
        let mut decoded = Played::default();
        let mut start = Vec::new();
        enc.start(&mut |b| start.push(b));
        for b in start {
            dec.midi1(0, b[0], b[1], b[2], &mut |e| decoded.play(&e));
        }
        let mut sent = Played::default();
        let mut held: Vec<(i32, i16)> = Vec::new();
        let mut next_id = 100;
        for step in 0..400 {
            let event = match r.below(6) {
                0 if held.len() < 15 => {
                    next_id += 1;
                    let key = 40 + r.below(40) as i16;
                    held.push((next_id, key));
                    let tuning = (r.below(200) as f32 - 100.0) / 10.0;
                    Event::note(
                        0,
                        NoteEvent::on(key, 0.5)
                            .with_id(next_id)
                            .with_tuning(tuning)
                            .with_channel(r.below(16) as i16),
                    )
                }
                1 if !held.is_empty() => {
                    let (id, key) = held.remove(r.below(held.len() as u64) as usize);
                    Event::note(0, NoteEvent::off(key, 0.0).with_id(id))
                }
                _ if !held.is_empty() => {
                    let (id, _) = held[r.below(held.len() as u64) as usize];
                    let (kind, value) = match r.below(3) {
                        // Tuning ±10 plus this stays inside the bend range.
                        0 => (
                            NoteExpressionKind::Pitch,
                            (r.below(2001) as f32 / 1000.0 - 1.0) * (range - 10.0),
                        ),
                        1 => (NoteExpressionKind::Timbre, r.below(1000) as f32 / 999.0),
                        _ => (NoteExpressionKind::Pressure, r.below(1000) as f32 / 999.0),
                    };
                    Event::note_expression(0, NoteRef::id(id), kind, value)
                }
                _ => continue,
            };
            sent.play(&event);
            let mut bytes = Vec::new();
            enc.encode(&event, &mut |b| bytes.push(b));
            for b in bytes {
                dec.midi1(0, b[0], b[1], b[2], &mut |e| decoded.play(&e));
            }
            // Every held note sounds where it was sent, within MIDI 1.0's
            // steps (a 14-bit bend over the range, 7-bit timbre and
            // pressure). Decoded pitch is tuning + Pitch too, but the
            // encoder carries tuning in the bend.
            assert_eq!(
                sent.order.len(),
                decoded.order.len(),
                "seed {seed} step {step}: one note on each"
            );
            for i in 0..sent.order.len() {
                if !sent.held[i] {
                    continue;
                }
                let (want, got) = (sent.values[i], decoded.values[i]);
                let pitch = |v: [f32; 4]| v[0] + v[1];
                assert!(
                    (pitch(want) - pitch(got)).abs() <= range / 8191.0,
                    "seed {seed} step {step} pitch: {want:?} vs {got:?}"
                );
                for k in 2..4 {
                    assert!(
                        (want[k] - got[k]).abs() <= 0.5 / 127.0 + 1e-6,
                        "seed {seed} step {step}: {want:?} vs {got:?}"
                    );
                }
                assert!(decoded.held[i]);
            }
        }
        assert_eq!(enc.counts(), EncoderCounts::default(), "seed {seed}");
        assert_eq!(dec.unsupported(), 0);
    }
}

#[test]
fn what_mpe_cannot_carry_is_counted() {
    let mut enc = Encoder::new(EncoderConfig::default());
    let mut sink = |_: [u8; 3]| {};
    enc.encode(
        &Event::note(0, NoteEvent::on(60, 1.0).with_id(1)),
        &mut sink,
    );
    enc.encode(
        &Event::note_expression(0, NoteRef::id(1), NoteExpressionKind::Volume, 2.0),
        &mut sink,
    );
    enc.encode(
        &Event::note_expression(0, NoteRef::id(1), NoteExpressionKind::Pitch, 60.0),
        &mut sink,
    );
    for i in 0..15 {
        enc.encode(
            &Event::note(0, NoteEvent::on(61, 1.0).with_id(10 + i)),
            &mut sink,
        );
    }
    assert_eq!(
        enc.take_counts(),
        EncoderCounts {
            uncarried: 1,
            clamped: 1,
            untracked: 0,
            shared: 1
        }
    );
}
