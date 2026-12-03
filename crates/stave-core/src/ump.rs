//! The Universal MIDI Packet (M2-104-UM v1.1.2): channel voice
//! messages, MIDI 1.0 (message type 2) and MIDI 2.0 (type 4), parsed
//! and written. Stateless: one packet in, one [`ChannelVoice`] out.
//! What the messages *mean* for notes (note ids, per-note pitch, MPE
//! zones) is [`mpe::Decoder`](crate::mpe::Decoder)'s, which takes
//! these.
//!
//! Every value is held at MIDI 2.0 resolution (16-bit velocity, 32-bit
//! controllers); a MIDI 1.0 message is scaled up with the spec's
//! min-center-max rule ([`scale_up`]), so both protocols reach the
//! decoder as one vocabulary.

/// A channel voice message's group, channel and meaning.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChannelVoice {
    /// UMP group, 0..=15 (0 for a MIDI 1.0 byte message).
    pub group: u8,
    /// MIDI channel, 0..=15.
    pub channel: u8,
    pub message: Message,
}

/// What a channel voice message says, at MIDI 2.0 resolution.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Message {
    NoteOff {
        key: u8,
        velocity: u16,
        attribute: Attribute,
    },
    /// Velocity 0 is a note on in MIDI 2.0 (a MIDI 1.0 velocity 0 is
    /// parsed as the [`NoteOff`](Self::NoteOff) it means).
    NoteOn {
        key: u8,
        velocity: u16,
        attribute: Attribute,
    },
    PolyPressure {
        key: u8,
        value: u32,
    },
    ControlChange {
        cc: u8,
        value: u32,
    },
    /// `bank` (MSB, LSB) when the message selects one.
    ProgramChange {
        program: u8,
        bank: Option<(u8, u8)>,
    },
    ChannelPressure(u32),
    /// Unsigned bipolar, centred at 0x8000_0000.
    PitchBend(u32),
    /// RPN `bank`/`index` set to `value`.
    Registered {
        bank: u8,
        index: u8,
        value: u32,
    },
    /// NRPN `bank`/`index` set to `value`.
    Assignable {
        bank: u8,
        index: u8,
        value: u32,
    },
    /// RPN `bank`/`index` moved by `delta`.
    RelativeRegistered {
        bank: u8,
        index: u8,
        delta: i32,
    },
    /// NRPN `bank`/`index` moved by `delta`.
    RelativeAssignable {
        bank: u8,
        index: u8,
        delta: i32,
    },
    /// Registered per-note controller `index` of `key` (#3 is the
    /// note's absolute pitch, 7.25).
    RegisteredPerNote {
        key: u8,
        index: u8,
        value: u32,
    },
    /// Assignable per-note controller `index` of `key` (74 is timbre,
    /// by MPE's convention).
    AssignablePerNote {
        key: u8,
        index: u8,
        value: u32,
    },
    /// Unsigned bipolar, centred at 0x8000_0000.
    PerNotePitchBend {
        key: u8,
        value: u32,
    },
    /// `detach`: the key's sounding notes stop answering per-note
    /// controllers; `reset`: the key's per-note controllers go to their
    /// defaults.
    PerNoteManagement {
        key: u8,
        detach: bool,
        reset: bool,
    },
}

/// A note on or off's attribute.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Attribute {
    None,
    Manufacturer(u16),
    Profile(u16),
    /// The note's pitch, Q7.9 semitones (the key is then an index).
    Pitch(u16),
    /// An attribute type the spec does not define yet.
    Other {
        kind: u8,
        data: u16,
    },
}

impl Attribute {
    fn from_wire(kind: u8, data: u16) -> Self {
        match kind {
            0 => Self::None,
            1 => Self::Manufacturer(data),
            2 => Self::Profile(data),
            3 => Self::Pitch(data),
            kind => Self::Other { kind, data },
        }
    }

    fn to_wire(self) -> (u8, u16) {
        match self {
            Self::None => (0, 0),
            Self::Manufacturer(d) => (1, d),
            Self::Profile(d) => (2, d),
            Self::Pitch(d) => (3, d),
            Self::Other { kind, data } => (kind, data),
        }
    }
}

/// Registered per-note controller #3: the note's absolute pitch, 7.25.
pub const PITCH_7_25: u8 = 3;
/// The assignable per-note controller MPE's timbre (CC 74) becomes.
pub const TIMBRE_CONTROLLER: u8 = 74;
/// RPN 0/0: the channel's pitch bend sensitivity.
pub const RPN_BEND_SENSITIVITY: (u8, u8) = (0, 0);
/// RPN 0/6: MPE's configuration message.
pub const RPN_MPE_CONFIGURATION: (u8, u8) = (0, 6);
/// RPN 0/7: per-note pitch bend sensitivity (7.25 semitones). The
/// spec (§7.4.13) gives it no default; [`PER_NOTE_BEND_DEFAULT`] is
/// MPE's member range.
pub const RPN_PER_NOTE_BEND_SENSITIVITY: (u8, u8) = (0, 7);
/// The per-note pitch bend range until RPN 0/7 says otherwise, in
/// semitones.
pub const PER_NOTE_BEND_DEFAULT: f32 = 48.0;

/// How many 32-bit words a packet whose first word is `word` holds
/// (by its message type, top nibble).
pub const fn packet_words(word: u32) -> usize {
    match word >> 28 {
        0x0 | 0x1 | 0x2 | 0x6 | 0x7 => 1,
        0x3 | 0x4 | 0x8 | 0x9 | 0xA => 2,
        0xB | 0xC => 3,
        _ => 4,
    }
}

/// Why a packet is not a channel voice message.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Fewer words than its message type needs.
    Truncated,
    /// Not a channel voice message (system, data, stream…): not
    /// musical events.
    NotChannelVoice,
    /// A channel voice status the spec leaves undefined.
    Undefined,
}

/// The channel voice message at the front of `words`, and how many
/// words its packet holds (skip that many for the next).
pub fn parse(words: &[u32]) -> (Result<ChannelVoice, Skip>, usize) {
    let Some(&w0) = words.first() else {
        return (Err(Skip::Truncated), 0);
    };
    let len = packet_words(w0);
    if words.len() < len {
        return (Err(Skip::Truncated), words.len());
    }
    let group = (w0 >> 24 & 0xF) as u8;
    let message = match w0 >> 28 {
        0x2 => {
            let [_, status, d1, d2] = w0.to_be_bytes();
            from_midi1(status, d1, d2).map(|mut m| {
                m.group = group;
                m
            })
        }
        0x4 => midi2(w0, words[1]).map(|message| ChannelVoice {
            group,
            channel: (w0 >> 16 & 0xF) as u8,
            message,
        }),
        _ => Err(Skip::NotChannelVoice),
    };
    (message, len)
}

fn midi2(w0: u32, w1: u32) -> Result<Message, Skip> {
    let [_, status, b2, b3] = w0.to_be_bytes();
    let (b2, b3) = (b2 & 0x7F, b3 & 0x7F);
    let velocity = (w1 >> 16) as u16;
    let attribute = || Attribute::from_wire(w0 as u8, w1 as u16);
    Ok(match status >> 4 {
        0x0 => Message::RegisteredPerNote {
            key: b2,
            index: w0 as u8,
            value: w1,
        },
        0x1 => Message::AssignablePerNote {
            key: b2,
            index: w0 as u8,
            value: w1,
        },
        0x2 => Message::Registered {
            bank: b2,
            index: b3,
            value: w1,
        },
        0x3 => Message::Assignable {
            bank: b2,
            index: b3,
            value: w1,
        },
        0x4 => Message::RelativeRegistered {
            bank: b2,
            index: b3,
            delta: w1 as i32,
        },
        0x5 => Message::RelativeAssignable {
            bank: b2,
            index: b3,
            delta: w1 as i32,
        },
        0x6 => Message::PerNotePitchBend { key: b2, value: w1 },
        0x8 => Message::NoteOff {
            key: b2,
            velocity,
            attribute: attribute(),
        },
        0x9 => Message::NoteOn {
            key: b2,
            velocity,
            attribute: attribute(),
        },
        0xA => Message::PolyPressure { key: b2, value: w1 },
        0xB => Message::ControlChange { cc: b2, value: w1 },
        0xC => Message::ProgramChange {
            program: (w1 >> 24) as u8 & 0x7F,
            bank: (w0 & 1 != 0).then_some(((w1 >> 8) as u8 & 0x7F, w1 as u8 & 0x7F)),
        },
        0xD => Message::ChannelPressure(w1),
        0xE => Message::PitchBend(w1),
        0xF => Message::PerNoteManagement {
            key: b2,
            detach: w0 & 2 != 0,
            reset: w0 & 1 != 0,
        },
        _ => return Err(Skip::Undefined),
    })
}

/// A MIDI 1.0 channel voice message (status and two data bytes) at
/// MIDI 2.0 resolution. A note on at velocity 0 is the note off it
/// means.
pub fn from_midi1(status: u8, d1: u8, d2: u8) -> Result<ChannelVoice, Skip> {
    let (d1, d2) = (d1 & 0x7F, d2 & 0x7F);
    let up7 = |v: u8| scale_up(u32::from(v), 7, 32);
    let velocity = |v: u8| scale_up(u32::from(v), 7, 16) as u16;
    let message = match status & 0xF0 {
        0x80 => Message::NoteOff {
            key: d1,
            velocity: velocity(d2),
            attribute: Attribute::None,
        },
        0x90 if d2 == 0 => Message::NoteOff {
            key: d1,
            velocity: 0,
            attribute: Attribute::None,
        },
        0x90 => Message::NoteOn {
            key: d1,
            velocity: velocity(d2),
            attribute: Attribute::None,
        },
        0xA0 => Message::PolyPressure {
            key: d1,
            value: up7(d2),
        },
        0xB0 => Message::ControlChange {
            cc: d1,
            value: up7(d2),
        },
        0xC0 => Message::ProgramChange {
            program: d1,
            bank: None,
        },
        0xD0 => Message::ChannelPressure(up7(d1)),
        0xE0 => Message::PitchBend(scale_up(u32::from(d1) | u32::from(d2) << 7, 14, 32)),
        _ => return Err(Skip::NotChannelVoice),
    };
    Ok(ChannelVoice {
        group: 0,
        channel: status & 0x0F,
        message,
    })
}

impl ChannelVoice {
    /// The MIDI 2.0 packet (type 4, two words); a message parsed from
    /// MIDI 1.0 is written at MIDI 2.0 resolution.
    pub fn to_words(&self) -> [u32; 2] {
        let head = |status: u8, b2: u8, b3: u8| {
            0x4000_0000
                | u32::from(self.group & 0xF) << 24
                | u32::from(status) << 20
                | u32::from(self.channel & 0xF) << 16
                | u32::from(b2 & 0x7F) << 8
                | u32::from(b3)
        };
        match self.message {
            Message::RegisteredPerNote { key, index, value } => [head(0x0, key, index), value],
            Message::AssignablePerNote { key, index, value } => [head(0x1, key, index), value],
            Message::Registered { bank, index, value } => [head(0x2, bank, index & 0x7F), value],
            Message::Assignable { bank, index, value } => [head(0x3, bank, index & 0x7F), value],
            Message::RelativeRegistered { bank, index, delta } => {
                [head(0x4, bank, index & 0x7F), delta as u32]
            }
            Message::RelativeAssignable { bank, index, delta } => {
                [head(0x5, bank, index & 0x7F), delta as u32]
            }
            Message::PerNotePitchBend { key, value } => [head(0x6, key, 0), value],
            Message::NoteOff {
                key,
                velocity,
                attribute,
            }
            | Message::NoteOn {
                key,
                velocity,
                attribute,
            } => {
                let status = if matches!(self.message, Message::NoteOn { .. }) {
                    0x9
                } else {
                    0x8
                };
                let (kind, data) = attribute.to_wire();
                [
                    head(status, key, kind),
                    u32::from(velocity) << 16 | u32::from(data),
                ]
            }
            Message::PolyPressure { key, value } => [head(0xA, key, 0), value],
            Message::ControlChange { cc, value } => [head(0xB, cc, 0), value],
            Message::ProgramChange { program, bank } => {
                let (flag, (msb, lsb)) = bank.map_or((0, (0, 0)), |b| (1, b));
                [
                    head(0xC, 0, flag),
                    u32::from(program & 0x7F) << 24
                        | u32::from(msb & 0x7F) << 8
                        | u32::from(lsb & 0x7F),
                ]
            }
            Message::ChannelPressure(v) => [head(0xD, 0, 0), v],
            Message::PitchBend(v) => [head(0xE, 0, 0), v],
            Message::PerNoteManagement { key, detach, reset } => {
                [head(0xF, key, u8::from(detach) << 1 | u8::from(reset)), 0]
            }
        }
    }

    /// As MIDI 1.0 bytes (status, data, data), scaled down by dropping
    /// low bits; `None` for what MIDI 1.0 cannot say in one message
    /// (per-note controllers and bend, per-note management, RPN/NRPN
    /// and relative controllers, which are several CCs).
    pub fn to_midi1(&self) -> Option<[u8; 3]> {
        let ch = self.channel & 0xF;
        let seven = |v: u32| (v >> 25) as u8;
        Some(match self.message {
            Message::NoteOff { key, velocity, .. } => [0x80 | ch, key, (velocity >> 9) as u8],
            // A MIDI 2.0 velocity that scales to 0 would read as an off.
            Message::NoteOn { key, velocity, .. } => {
                [0x90 | ch, key, ((velocity >> 9) as u8).max(1)]
            }
            Message::PolyPressure { key, value } => [0xA0 | ch, key, seven(value)],
            Message::ControlChange { cc, value } => [0xB0 | ch, cc, seven(value)],
            Message::ProgramChange { program, .. } => [0xC0 | ch, program, 0],
            Message::ChannelPressure(v) => [0xD0 | ch, seven(v), 0],
            Message::PitchBend(v) => {
                let v14 = v >> 18;
                [0xE0 | ch, (v14 & 0x7F) as u8, (v14 >> 7) as u8]
            }
            _ => return None,
        })
    }
}

/// The spec's min-center-max upscaling of a `from`-bit value to `to`
/// bits: 0 stays 0, the centre stays the centre, the top reaches the
/// top.
pub const fn scale_up(value: u32, from: u32, to: u32) -> u32 {
    let scale = to - from;
    let shifted = value << scale;
    let center = 1 << (from - 1);
    if value <= center {
        return shifted;
    }
    let repeat_bits = from - 1;
    let mut repeat = value & ((1 << repeat_bits) - 1);
    repeat = if scale > repeat_bits {
        repeat << (scale - repeat_bits)
    } else {
        repeat >> (repeat_bits - scale)
    };
    let mut out = shifted;
    while repeat != 0 {
        out |= repeat;
        repeat >>= repeat_bits;
    }
    out
}

/// A 32-bit unipolar value as 0..=1.
pub fn unipolar(value: u32) -> f32 {
    (f64::from(value) / f64::from(u32::MAX)) as f32
}

/// 0..=1 as a 32-bit unipolar value.
pub fn from_unipolar(value: f32) -> u32 {
    (f64::from(value.clamp(0.0, 1.0)) * f64::from(u32::MAX)).round() as u32
}

/// A 32-bit bipolar value (centre 0x8000_0000) as −1..=1.
pub fn bipolar(value: u32) -> f32 {
    let d = i64::from(value) - 0x8000_0000;
    (d as f64
        / if d >= 0 {
            0x7FFF_FFFF as f64
        } else {
            0x8000_0000u32 as f64
        }) as f32
}

/// −1..=1 as a 32-bit bipolar value.
pub fn from_bipolar(value: f32) -> u32 {
    let v = f64::from(value.clamp(-1.0, 1.0));
    (0x8000_0000u32 as f64
        + v * if v >= 0.0 {
            0x7FFF_FFFF as f64
        } else {
            0x8000_0000u32 as f64
        })
    .round() as u32
}

/// A 7.25 fixed-point value (per-note pitch, bend sensitivity) in
/// semitones.
pub fn semitones_7_25(value: u32) -> f32 {
    (f64::from(value) / f64::from(1u32 << 25)) as f32
}

/// Semitones as 7.25 fixed point, held to its range (0..128).
pub fn to_7_25(semitones: f32) -> u32 {
    (f64::from(semitones).clamp(0.0, 128.0 - 1.0 / f64::from(1u32 << 25)) * f64::from(1u32 << 25))
        .round() as u32
}

/// A Q7.9 note-on pitch attribute in semitones.
pub fn semitones_7_9(value: u16) -> f32 {
    f32::from(value) / 512.0
}

/// Semitones as Q7.9, held to its range.
pub fn to_7_9(semitones: f32) -> u16 {
    (semitones.clamp(0.0, 128.0 - 1.0 / 512.0) * 512.0).round() as u16
}

/// A 16-bit velocity as 0..=1, exactly (v / 65535).
pub fn velocity(value: u16) -> f64 {
    f64::from(value) / 65535.0
}

#[cfg(test)]
pub(crate) mod tests;
