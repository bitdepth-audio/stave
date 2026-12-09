use super::*;

/// SplitMix64, seeded: the random streams the properties sweep.
pub(crate) struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Any MIDI 2.0 channel voice message, with every field in range.
fn any_message(r: &mut Rng) -> ChannelVoice {
    let (b, k, w) = (
        (r.next() & 0x7F) as u8,
        (r.next() & 0x7F) as u8,
        r.next() as u32,
    );
    let attribute = match r.below(5) {
        0 => Attribute::None,
        1 => Attribute::Manufacturer(w as u16),
        2 => Attribute::Profile(w as u16),
        3 => Attribute::Pitch(w as u16),
        _ => Attribute::Other {
            kind: 4 + r.below(252) as u8,
            data: w as u16,
        },
    };
    let message = match r.below(16) {
        0 => Message::NoteOff {
            key: k,
            velocity: (w >> 16) as u16,
            attribute,
        },
        1 => Message::NoteOn {
            key: k,
            velocity: (w >> 16) as u16,
            attribute,
        },
        2 => Message::PolyPressure { key: k, value: w },
        3 => Message::ControlChange { cc: k, value: w },
        4 => Message::ProgramChange {
            program: k,
            bank: (w & 1 != 0).then_some((b, (w >> 8) as u8 & 0x7F)),
        },
        5 => Message::ChannelPressure(w),
        6 => Message::PitchBend(w),
        7 => Message::Registered {
            bank: b,
            index: k,
            value: w,
        },
        8 => Message::Assignable {
            bank: b,
            index: k,
            value: w,
        },
        9 => Message::RelativeRegistered {
            bank: b,
            index: k,
            delta: w as i32,
        },
        10 => Message::RelativeAssignable {
            bank: b,
            index: k,
            delta: w as i32,
        },
        11 => Message::RegisteredPerNote {
            key: k,
            index: r.next() as u8,
            value: w,
        },
        12 => Message::AssignablePerNote {
            key: k,
            index: r.next() as u8,
            value: w,
        },
        13 => Message::PerNotePitchBend { key: k, value: w },
        _ => Message::PerNoteManagement {
            key: k,
            detach: w & 2 != 0,
            reset: w & 1 != 0,
        },
    };
    ChannelVoice {
        group: r.below(16) as u8,
        channel: r.below(16) as u8,
        message,
    }
}

#[test]
fn every_midi2_message_round_trips() {
    let mut r = Rng(1);
    for _ in 0..200_000 {
        let m = any_message(&mut r);
        let words = m.to_words();
        assert_eq!(parse(&words), (Ok(m), 2), "{m:?} as {words:08X?}");
    }
}

#[test]
fn random_words_never_panic_and_always_advance() {
    let mut r = Rng(2);
    for _ in 0..20_000 {
        let words: Vec<u32> = (0..r.below(12)).map(|_| r.next() as u32).collect();
        let mut at = 0;
        while at < words.len() {
            let (_, used) = parse(&words[at..]);
            assert!(used > 0, "stuck at {at} in {words:08X?}");
            at += used;
        }
    }
    assert_eq!(parse(&[]), (Err(Skip::Truncated), 0));
    assert_eq!(
        parse(&[0x4090_3C00]),
        (Err(Skip::Truncated), 1),
        "a type 4 packet needs two words"
    );
    assert_eq!(
        parse(&[0x1000_F800]).0,
        Err(Skip::NotChannelVoice),
        "a clock is not a note"
    );
    assert_eq!(
        parse(&[0x4070_0000, 0]).0,
        Err(Skip::Undefined),
        "status 0x7 is undefined"
    );
}

#[test]
fn midi1_messages_scale_up_and_back_unchanged() {
    for status in [0x80u8, 0x90, 0xA0, 0xB0, 0xC0, 0xD0, 0xE0] {
        for ch in 0..16u8 {
            for d1 in (0..128u8).step_by(7) {
                for d2 in 0..128u8 {
                    let (d2, bytes) = match status {
                        0xC0 | 0xD0 => (0, [status | ch, d1, 0]),
                        _ => (d2, [status | ch, d1, d2]),
                    };
                    let m = from_midi1(bytes[0], bytes[1], d2).unwrap();
                    let expect = if status == 0x90 && d2 == 0 {
                        [0x80 | ch, d1, 0]
                    } else {
                        bytes
                    };
                    assert_eq!(m.to_midi1(), Some(expect), "{bytes:02X?}");
                    // And through a type 2 packet.
                    let word = 0x2000_0000
                        | u32::from(bytes[0]) << 16
                        | u32::from(d1) << 8
                        | u32::from(d2);
                    assert_eq!(parse(&[word]).0.map(|m| m.to_midi1()), Ok(Some(expect)));
                }
            }
        }
    }
}

#[test]
fn min_center_max_scaling_is_the_specs() {
    // M2-104 §3.3 (Min-Center-Max): 0 → 0, centre → centre, top → top.
    assert_eq!(
        (
            scale_up(0, 7, 32),
            scale_up(64, 7, 32),
            scale_up(127, 7, 32)
        ),
        (0, 0x8000_0000, 0xFFFF_FFFF)
    );
    assert_eq!(
        (
            scale_up(0, 7, 16),
            scale_up(64, 7, 16),
            scale_up(127, 7, 16)
        ),
        (0, 0x8000, 0xFFFF)
    );
    assert_eq!(
        (scale_up(0x2000, 14, 32), scale_up(0x3FFF, 14, 32)),
        (0x8000_0000, 0xFFFF_FFFF)
    );
    let mut last = 0;
    for v in 1..128 {
        let up = scale_up(v, 7, 32);
        assert!(up > last, "monotonic at {v}");
        last = up;
    }
    assert_eq!(
        (bipolar(0x8000_0000), bipolar(0xFFFF_FFFF), bipolar(0)),
        (0.0, 1.0, -1.0)
    );
    assert_eq!(
        (from_bipolar(0.0), from_bipolar(1.0), from_bipolar(-1.0)),
        (0x8000_0000, 0xFFFF_FFFF, 0)
    );
    assert_eq!(
        (unipolar(u32::MAX), from_unipolar(1.0), from_unipolar(0.0)),
        (1.0, u32::MAX, 0)
    );
    assert_eq!(velocity(0xFFFF), 1.0);
}

#[test]
fn fixed_point_pitches_are_the_specs() {
    // §7.4.13.2: the per-note bend sensitivity is 7.25, whole semitones
    // above the binary point (0x0600_0000 is 3: the spec's 0x0C000000
    // "1200 cents" example counts 6 — its own definition gives 6). The
    // spec gives no default; MPE's 48 stands in.
    assert_eq!(semitones_7_25(48 << 25), 48.0);
    assert_eq!(semitones_7_25(0x0C00_0000), 6.0);
    assert_eq!(to_7_25(60.5), 60 << 25 | 1 << 24);
    // §7.4.14 attribute type 3: Q7.9.
    assert_eq!(semitones_7_9(60 << 9 | 256), 60.5);
    assert_eq!(to_7_9(60.5), 60 << 9 | 256);
    assert_eq!(PER_NOTE_BEND_DEFAULT, 48.0);
}

#[test]
fn a_midi2_note_on_with_velocity_zero_is_a_note_on() {
    // §7.4.2: "a velocity value of zero does not function as a Note Off".
    let (m, _) = parse(&[0x4093_3C03, 0x0000_7A00]);
    assert_eq!(
        m.unwrap().message,
        Message::NoteOn {
            key: 60,
            velocity: 0,
            attribute: Attribute::Pitch(0x7A00)
        }
    );
    assert_eq!(m.unwrap().channel, 3);
    let on = ChannelVoice {
        group: 0,
        channel: 0,
        message: Message::NoteOn {
            key: 60,
            velocity: 1,
            attribute: Attribute::None,
        },
    };
    assert_eq!(
        on.to_midi1(),
        Some([0x90, 60, 1]),
        "scaled down, it stays a note on"
    );
}
