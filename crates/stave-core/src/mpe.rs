//! MIDI in, the note model out, and back: [`Decoder`] turns MIDI 1.0
//! and MIDI 2.0 channel voice messages (MPE included) into stave
//! [`Event`]s with note ids and per-note expression; [`Encoder`] turns
//! events back into MPE for a plugin that only speaks MIDI 1.0, and
//! [`Midi2Encoder`] into MIDI 2.0 for one that takes it.
//!
//! Both are fixed-size state machines: no allocation, no locks, safe on
//! the audio thread.
//!
//! **Decoding.** Every note on gets a fresh note id, so the same key on
//! two channels (or struck again while its release rings) never
//! collides. Per-note input becomes [`NoteExpression`](EventKind::NoteExpression) events:
//!
//! | MIDI | becomes |
//! |---|---|
//! | MIDI 2.0 per-note pitch bend (× RPN 0/7 range, default 48) | `Pitch` |
//! | MIDI 2.0 registered per-note controller #3 (pitch 7.25) | `Pitch` (from the key and tuning) |
//! | MIDI 2.0 note-on pitch attribute (7.9) | [`NoteEvent::tuning`] |
//! | MIDI 2.0 assignable per-note controller 74 | `Timbre` |
//! | poly pressure (1.0 and 2.0) | `Pressure` |
//! | on an MPE member channel: bend (× member range), CC 74, channel pressure | `Pitch`, `Timbre`, `Pressure` |
//!
//! MPE is on once an MPE configuration message (RPN 0/6 on channel 1 or
//! 16) arrives, or [`Decoder::configure`] is called; until then every
//! channel is a plain MIDI channel, as the spec has it. Anything on a
//! plain or master channel that is not a note stays a channel
//! [`Expression`](crate::EventKind::Expression) exactly as
//! [`Event::from_midi`] makes it (RPN 0, the bend range, travels as its
//! CCs, which [`Expression`](crate::Expression) reads).
//!
//! MPE edge cases, as the decoder plays them:
//! - A member channel's bend, CC 74 and pressure stand until changed, as
//!   MIDI has them: a note on starts from the channel's latest values,
//!   sent right after it on the same frame. So a bend before the note on
//!   and one just after it make the same events. While nothing is held
//!   on the channel they move no note (its released notes keep where
//!   they were).
//! - A busy member channel (two notes held on one channel) moves every
//!   note on it, as MPE has it.
//! - A note on on a member channel detaches the channel's released
//!   notes: their release no longer follows the channel.
//! - Zone reconfiguration releases every note on the channels it
//!   touches and resets their bend ranges (member 48, master 2).
//!
//! What has no place in the model (other per-note controllers, NRPNs
//! and relative controllers in MIDI 2.0, unknown RPNs) is counted
//! ([`Decoder::unsupported`]), never silently lost.

use crate::event::{Event, EventKind, ExpressionEvent, ExpressionKind, NoteEvent, NoteKind};
use crate::note_expression::{NoteExpressionEvent, NoteExpressionKind, NoteRef};
use crate::ump::{self, ChannelVoice, Message};

mod midi2;
pub use midi2::Midi2Encoder;

/// The member channels' bend range until RPN 0 says otherwise.
pub const MEMBER_BEND_DEFAULT: f32 = 48.0;
/// The master channel's bend range until RPN 0 says otherwise.
pub const MASTER_BEND_DEFAULT: f32 = 2.0;

const CC_RPN_MSB: u8 = 101;
const CC_RPN_LSB: u8 = 100;
const CC_NRPN_MSB: u8 = 99;
const CC_NRPN_LSB: u8 = 98;
const CC_DATA_MSB: u8 = 6;
const CC_DATA_LSB: u8 = 38;
const CC_DATA_INCREMENT: u8 = 96;
const CC_DATA_DECREMENT: u8 = 97;
const CC_TIMBRE: u8 = 74;
const CC_ALL_SOUND_OFF: u8 = 120;
const CC_ALL_NOTES_OFF: u8 = 123;

/// An MPE zone: the lower one has its master on channel 1 (0 here) and
/// members upward from 2; the upper one its master on 16 (15) and
/// members downward from 15.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Zone {
    Lower,
    Upper,
}

impl Zone {
    fn index(self) -> usize {
        self as usize
    }

    /// The zone's master channel (0-based).
    pub const fn master(self) -> u8 {
        match self {
            Self::Lower => 0,
            Self::Upper => 15,
        }
    }

    /// The zone's `n`th member channel (0-based), `n` from 0.
    pub const fn member(self, n: u8) -> u8 {
        match self {
            Self::Lower => 1 + n,
            Self::Upper => 14 - n,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Role {
    Plain,
    Master(Zone),
    Member(Zone),
}

#[derive(Copy, Clone, Debug, Default)]
struct Note {
    id: i32,
    tuning: f32,
    /// From registered per-note controller #3: semitones from key + tuning.
    offset: f32,
    /// MIDI 2.0 per-note bend, semitones.
    note_bend: f32,
    /// MPE member channel bend, semitones.
    member_bend: f32,
}

impl Note {
    fn pitch(&self) -> f32 {
        self.offset + self.note_bend + self.member_bend
    }
}

const PITCH: usize = 0;
const TIMBRE: usize = 1;
const PRESSURE: usize = 2;

#[derive(Copy, Clone, Debug)]
struct Channel {
    /// The selected (N)RPN, MSB and LSB; 127/127 is none.
    rpn: [u8; 2],
    nrpn: bool,
    data_msb: u8,
    /// RPN 0/7: MIDI 2.0 per-note bend range, semitones.
    per_note_range: f32,
    /// Keys sounding under a note on not yet released.
    held: u128,
    /// Keys whose note still answers per-note input (held, or released
    /// and not yet detached).
    attached: u128,
    notes: [Note; 128],
    /// On a member channel: its latest bend (−1..=1), timbre and
    /// pressure, which a note on starts from.
    current: [Option<f32>; 3],
}

const NO_RPN: [u8; 2] = [127, 127];

impl Channel {
    const fn new() -> Self {
        Self {
            rpn: NO_RPN,
            nrpn: false,
            data_msb: 0,
            per_note_range: ump::PER_NOTE_BEND_DEFAULT,
            held: 0,
            attached: 0,
            notes: [Note {
                id: -1,
                tuning: 0.0,
                offset: 0.0,
                note_bend: 0.0,
                member_bend: 0.0,
            }; 128],
            current: [None; 3],
        }
    }
}

fn keys(mut set: u128) -> impl Iterator<Item = u8> {
    core::iter::from_fn(move || {
        (set != 0).then(|| {
            let k = set.trailing_zeros() as u8;
            set &= set - 1;
            k
        })
    })
}

/// MIDI (1.0 bytes or UMP) into stave events, MPE and MIDI 2.0
/// per-note expression included. See the [module](self) docs.
#[derive(Clone, Debug)]
pub struct Decoder {
    next_id: i32,
    /// Member channels per zone; 0 is no zone.
    members: [u8; 2],
    member_range: [f32; 2],
    roles: [Role; 16],
    channels: [Channel; 16],
    unsupported: u32,
    /// The message being read came as MIDI 1.0 (bytes or a type 2
    /// packet): its values read exactly as their 7 or 14 bits.
    legacy: bool,
    /// CC 88 is the low seven bits of the next MIDI 1.0 note-on velocity.
    velocity_lsb: [Option<(u8, usize)>; 16],
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// No zones (plain MIDI) until an MPE configuration message.
    pub const fn new() -> Self {
        Self {
            next_id: 0,
            members: [0; 2],
            member_range: [MEMBER_BEND_DEFAULT; 2],
            roles: [Role::Plain; 16],
            channels: [Channel::new(); 16],
            unsupported: 0,
            legacy: false,
            velocity_lsb: [None; 16],
        }
    }

    /// Forget every note and setting, without events (the voices are
    /// cleared with it).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Member channels in `zone` (0: no such zone).
    pub fn members(&self, zone: Zone) -> u8 {
        self.members[zone.index()]
    }

    /// The member bend range of `zone`, semitones.
    pub fn member_range(&self, zone: Zone) -> f32 {
        self.member_range[zone.index()]
    }

    /// Messages with no place in the model, since the last
    /// [`take_unsupported`](Self::take_unsupported).
    pub fn unsupported(&self) -> u32 {
        self.unsupported
    }

    /// The unsupported count, zeroed.
    pub fn take_unsupported(&mut self) -> u32 {
        core::mem::take(&mut self.unsupported)
    }

    /// Set `zone` to `members` member channels (0 removes it), as an MPE
    /// configuration message would: for a controller that does not send
    /// one. Releases the notes on every channel it touches, at `frame`.
    pub fn configure(
        &mut self,
        frame: usize,
        zone: Zone,
        members: u8,
        out: &mut impl FnMut(Event),
    ) {
        let members = members.min(15);
        let other = match zone {
            Zone::Lower => Zone::Upper,
            Zone::Upper => Zone::Lower,
        };
        let before = self.roles;
        self.members[zone.index()] = members;
        // The newer zone wins; the other shrinks to fit (15 channels of
        // members between the two masters, and each needs its master).
        let room = 14u8.saturating_sub(members);
        if members == 15 {
            self.members[other.index()] = 0;
        } else if self.members[other.index()] > room {
            self.members[other.index()] = room;
        }
        let mut roles = [Role::Plain; 16];
        for z in [Zone::Lower, Zone::Upper] {
            let n = self.members[z.index()];
            if n > 0 {
                roles[z.master() as usize] = Role::Master(z);
                for m in 0..n {
                    roles[z.member(m) as usize] = Role::Member(z);
                }
            }
        }
        self.roles = roles;
        self.member_range[zone.index()] = MEMBER_BEND_DEFAULT;
        let in_zone = |r: Role| matches!(r, Role::Member(z) | Role::Master(z) if z == zone);
        for ch in 0..16u8 {
            let (was, is) = (before[ch as usize], roles[ch as usize]);
            if in_zone(was) || in_zone(is) || was != is {
                self.release_channel(frame, ch, out);
            }
            if is == Role::Master(zone) {
                // The master's range resets to 2: RPN 0 as its CCs, for
                // the instrument's channel expression.
                self.bend_range_ccs(frame, ch, MASTER_BEND_DEFAULT as u8, 0, out);
            }
        }
    }

    /// Release every held note, at `frame` (a transport stop, the end
    /// of a stream).
    pub fn release_all(&mut self, frame: usize, out: &mut impl FnMut(Event)) {
        for ch in 0..16 {
            self.release_channel(frame, ch, out);
        }
    }

    fn release_channel(&mut self, frame: usize, ch: u8, out: &mut impl FnMut(Event)) {
        let c = &mut self.channels[ch as usize];
        for key in keys(c.held) {
            let id = c.notes[key as usize].id;
            out(note(frame, NoteKind::Off, ch, key, id, 0.0, 0.0));
        }
        c.held = 0;
        c.attached = 0;
        c.current = [None; 3];
    }

    /// One MIDI 1.0 channel message at `frame`.
    pub fn midi1(
        &mut self,
        frame: usize,
        status: u8,
        data1: u8,
        data2: u8,
        out: &mut impl FnMut(Event),
    ) {
        if let Ok(message) = ump::from_midi1(status, data1, data2) {
            self.read(frame, &message, true, out);
        }
    }

    /// The UMP packet at the front of `words`, at `frame`; returns how
    /// many words it took. Packets that are not channel voice messages
    /// (clock, system exclusive, stream) are not events and are skipped.
    pub fn ump(&mut self, frame: usize, words: &[u32], out: &mut impl FnMut(Event)) -> usize {
        let (message, used) = ump::parse(words);
        match message {
            Ok(m) => self.read(frame, &m, words[0] >> 28 == 0x2, out),
            Err(ump::Skip::Undefined) => self.unsupported += 1,
            Err(_) => {}
        }
        used
    }

    /// One MIDI 2.0 channel voice message at `frame`.
    pub fn message(&mut self, frame: usize, m: &ChannelVoice, out: &mut impl FnMut(Event)) {
        self.read(frame, m, false, out);
    }

    fn read(&mut self, frame: usize, m: &ChannelVoice, legacy: bool, out: &mut impl FnMut(Event)) {
        self.legacy = legacy;
        let (unit, unit16, bend) = (
            |v| unit(v, legacy),
            |v| unit16(v, legacy),
            |v| bend(v, legacy),
        );
        let ch = m.channel & 0xF;
        let is_velocity_note = legacy && matches!(m.message, Message::NoteOn { .. });
        let velocity_lsb = if legacy {
            if let Message::ControlChange { cc: 88, value } = m.message {
                if let Some((lsb, pending_frame)) = self.velocity_lsb[ch as usize].take() {
                    out(expression(
                        pending_frame,
                        ch,
                        ExpressionKind::Cc {
                            cc: 88,
                            value: f64::from(lsb) / 127.0,
                        },
                    ));
                }
                self.velocity_lsb[ch as usize] = Some(((value >> 25) as u8, frame));
                return;
            }
            let pending = core::mem::take(&mut self.velocity_lsb[ch as usize]);
            if let Some((lsb, pending_frame)) = pending {
                if is_velocity_note {
                    Some(lsb)
                } else {
                    out(expression(
                        pending_frame,
                        ch,
                        ExpressionKind::Cc {
                            cc: 88,
                            value: f64::from(lsb) / 127.0,
                        },
                    ));
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let role = self.roles[ch as usize];
        match m.message {
            Message::NoteOn {
                key,
                velocity,
                attribute,
            } => {
                let velocity = if let Some(lsb) = velocity_lsb {
                    let msb = ((u32::from(velocity) * 127 + 32_767) / 65_535) as u16;
                    let value = (u32::from(msb) << 7) | u32::from(lsb);
                    f64::from(value) / 16_383.0
                } else {
                    unit16(velocity)
                };
                self.note_on(frame, ch, key, velocity, attribute, out)
            }
            Message::NoteOff { key, velocity, .. } => {
                let c = &mut self.channels[ch as usize];
                let bit = 1u128 << key;
                let id = if c.held & bit != 0 {
                    c.notes[key as usize].id
                } else {
                    -1
                };
                c.held &= !bit;
                out(note(
                    frame,
                    NoteKind::Off,
                    ch,
                    key,
                    id,
                    unit16(velocity),
                    0.0,
                ));
            }
            Message::PolyPressure { key, value } => self.per_note(
                frame,
                ch,
                key,
                NoteExpressionKind::Pressure,
                unit(value) as f32,
                out,
            ),
            Message::ControlChange { cc, value } => self.control(frame, ch, role, cc, value, out),
            Message::ChannelPressure(value) => match role {
                Role::Member(_) => self.member(frame, ch, PRESSURE, unit(value) as f32, out),
                _ => out(expression(frame, ch, ExpressionKind::Pressure(unit(value)))),
            },
            Message::PitchBend(value) => match role {
                Role::Member(_) => self.member(frame, ch, PITCH, bend(value) as f32, out),
                _ => out(expression(
                    frame,
                    ch,
                    ExpressionKind::PitchBend(bend(value)),
                )),
            },
            Message::Registered { bank, index, value } => {
                let (semis, cents) = ((value >> 25) as u8, (value >> 18 & 0x7F) as u8);
                match (bank, index) {
                    (0, 0) => match role {
                        Role::Member(z) => {
                            self.member_range[z.index()] =
                                f32::from(semis) + f32::from(cents) / 100.0
                        }
                        _ => self.bend_range_ccs(frame, ch, semis, cents, out),
                    },
                    (0, 6) => self.mcm(frame, ch, semis, out),
                    (0, 7) => {
                        self.channels[ch as usize].per_note_range = ump::semitones_7_25(value)
                    }
                    _ => self.unsupported += 1,
                }
            }
            Message::RegisteredPerNote {
                key,
                index: ump::PITCH_7_25,
                value,
            } => {
                let c = &mut self.channels[ch as usize];
                if c.attached & 1u128 << key != 0 {
                    let n = &mut c.notes[key as usize];
                    n.offset = ump::semitones_7_25(value) - f32::from(key) - n.tuning;
                    let (id, pitch) = (n.id, n.pitch());
                    out(note_expression(
                        frame,
                        ch,
                        key,
                        id,
                        NoteExpressionKind::Pitch,
                        pitch,
                    ));
                }
            }
            Message::AssignablePerNote {
                key,
                index: ump::TIMBRE_CONTROLLER,
                value,
            } => self.per_note(
                frame,
                ch,
                key,
                NoteExpressionKind::Timbre,
                unit(value) as f32,
                out,
            ),
            Message::PerNotePitchBend { key, value } => {
                let c = &mut self.channels[ch as usize];
                if c.attached & 1u128 << key != 0 {
                    let range = c.per_note_range;
                    let n = &mut c.notes[key as usize];
                    n.note_bend = ump::bipolar(value) * range;
                    let (id, pitch) = (n.id, n.pitch());
                    out(note_expression(
                        frame,
                        ch,
                        key,
                        id,
                        NoteExpressionKind::Pitch,
                        pitch,
                    ));
                }
            }
            Message::PerNoteManagement { key, detach, reset } => {
                let c = &mut self.channels[ch as usize];
                let bit = 1u128 << key;
                if reset && c.attached & bit != 0 {
                    let n = &mut c.notes[key as usize];
                    (n.offset, n.note_bend) = (0.0, 0.0);
                    let (id, pitch) = (n.id, n.pitch());
                    out(note_expression(
                        frame,
                        ch,
                        key,
                        id,
                        NoteExpressionKind::Pitch,
                        pitch,
                    ));
                }
                if detach {
                    c.attached &= !bit;
                }
            }
            Message::ProgramChange { .. } => {}
            Message::RegisteredPerNote { .. }
            | Message::AssignablePerNote { .. }
            | Message::Assignable { .. }
            | Message::RelativeRegistered { .. }
            | Message::RelativeAssignable { .. } => self.unsupported += 1,
        }
    }

    fn note_on(
        &mut self,
        frame: usize,
        ch: u8,
        key: u8,
        velocity: f64,
        attribute: ump::Attribute,
        out: &mut impl FnMut(Event),
    ) {
        let member = matches!(self.roles[ch as usize], Role::Member(_));
        let zone_range = match self.roles[ch as usize] {
            Role::Member(z) => self.member_range[z.index()],
            _ => 0.0,
        };
        let id = self.next_id;
        self.next_id = if self.next_id == i32::MAX {
            0
        } else {
            self.next_id + 1
        };
        let c = &mut self.channels[ch as usize];
        let bit = 1u128 << key;
        if c.held & bit != 0 {
            // Struck again without a release: the old note ends first.
            out(note(
                frame,
                NoteKind::Off,
                ch,
                key,
                c.notes[key as usize].id,
                0.0,
                0.0,
            ));
        }
        if member {
            // The channel is this note's now: released notes on it stop
            // following it.
            c.attached &= c.held;
        }
        let tuning = match attribute {
            ump::Attribute::Pitch(p) => ump::semitones_7_9(p) - f32::from(key),
            _ => 0.0,
        };
        c.held |= bit;
        c.attached |= bit;
        c.notes[key as usize] = Note {
            id,
            tuning,
            ..Note::default()
        };
        out(note(frame, NoteKind::On, ch, key, id, velocity, tuning));
        if member {
            let start = c.current;
            let n = &mut c.notes[key as usize];
            if let Some(b) = start[PITCH] {
                n.member_bend = b * zone_range;
                out(note_expression(
                    frame,
                    ch,
                    key,
                    id,
                    NoteExpressionKind::Pitch,
                    n.pitch(),
                ));
            }
            if let Some(t) = start[TIMBRE] {
                out(note_expression(
                    frame,
                    ch,
                    key,
                    id,
                    NoteExpressionKind::Timbre,
                    t,
                ));
            }
            if let Some(p) = start[PRESSURE] {
                out(note_expression(
                    frame,
                    ch,
                    key,
                    id,
                    NoteExpressionKind::Pressure,
                    p,
                ));
            }
        }
    }

    /// Per-note `kind` of `key` on `ch`, when a note there answers.
    fn per_note(
        &mut self,
        frame: usize,
        ch: u8,
        key: u8,
        kind: NoteExpressionKind,
        value: f32,
        out: &mut impl FnMut(Event),
    ) {
        let c = &self.channels[ch as usize];
        if c.attached & 1u128 << key != 0 {
            out(note_expression(
                frame,
                ch,
                key,
                c.notes[key as usize].id,
                kind,
                value,
            ));
        }
    }

    /// A member channel's bend (−1..=1), timbre or pressure: the
    /// channel's from now on, and every note it moves while one is held.
    fn member(
        &mut self,
        frame: usize,
        ch: u8,
        what: usize,
        value: f32,
        out: &mut impl FnMut(Event),
    ) {
        let range = match self.roles[ch as usize] {
            Role::Member(z) => self.member_range[z.index()],
            _ => return,
        };
        let c = &mut self.channels[ch as usize];
        c.current[what] = Some(value);
        if c.held == 0 {
            return;
        }
        for key in keys(c.attached) {
            let n = &mut c.notes[key as usize];
            let (kind, v) = match what {
                PITCH => {
                    n.member_bend = value * range;
                    (NoteExpressionKind::Pitch, n.pitch())
                }
                TIMBRE => (NoteExpressionKind::Timbre, value),
                _ => (NoteExpressionKind::Pressure, value),
            };
            out(note_expression(frame, ch, key, n.id, kind, v));
        }
    }

    fn control(
        &mut self,
        frame: usize,
        ch: u8,
        role: Role,
        cc: u8,
        value: u32,
        out: &mut impl FnMut(Event),
    ) {
        let seven = (value >> 25) as u8;
        let member = matches!(role, Role::Member(_));
        let c = &mut self.channels[ch as usize];
        let mut data = None;
        match cc {
            CC_RPN_MSB => (c.rpn[0], c.nrpn) = (seven, false),
            CC_RPN_LSB => (c.rpn[1], c.nrpn) = (seven, false),
            CC_NRPN_MSB | CC_NRPN_LSB => (c.rpn, c.nrpn) = (NO_RPN, true),
            CC_DATA_MSB => {
                c.data_msb = seven;
                data = Some((seven, 0));
            }
            CC_DATA_LSB => data = Some((c.data_msb, seven)),
            CC_TIMBRE if member => {
                return self.member(frame, ch, TIMBRE, unit(value, self.legacy) as f32, out)
            }
            CC_ALL_SOUND_OFF | CC_ALL_NOTES_OFF => {
                let chokes = match role {
                    Role::Master(z) => {
                        let mut set = 1u32 << ch;
                        for m in 0..self.members[z.index()] {
                            set |= 1 << z.member(m);
                        }
                        set
                    }
                    _ => 1 << ch,
                };
                for c in 0..16u8 {
                    if chokes & 1 << c != 0 {
                        let channel = &mut self.channels[c as usize];
                        for key in keys(channel.held | channel.attached) {
                            out(note(
                                frame,
                                NoteKind::Choke,
                                c,
                                key,
                                channel.notes[key as usize].id,
                                0.0,
                                0.0,
                            ));
                        }
                        (channel.held, channel.attached) = (0, 0);
                    }
                }
                return;
            }
            _ => {}
        }
        let rpn = c.rpn;
        let nrpn = c.nrpn;
        if let (Some((msb, lsb)), false) = (data, nrpn) {
            match (rpn, role) {
                ([0, 0], Role::Member(z)) => {
                    self.member_range[z.index()] = f32::from(msb) + f32::from(lsb) / 100.0
                }
                ([0, 6], _) if cc == CC_DATA_MSB => self.mcm(frame, ch, msb, out),
                _ => {}
            }
        }
        // A member channel's (N)RPN traffic is the zone's, not the
        // instrument's; everything else stays a channel controller.
        let rpn_traffic = matches!(
            cc,
            CC_RPN_MSB
                | CC_RPN_LSB
                | CC_NRPN_MSB
                | CC_NRPN_LSB
                | CC_DATA_MSB
                | CC_DATA_LSB
                | CC_DATA_INCREMENT
                | CC_DATA_DECREMENT
        );
        if !(member && rpn_traffic) {
            out(expression(
                frame,
                ch,
                ExpressionKind::Cc {
                    cc,
                    value: unit(value, self.legacy),
                },
            ));
        }
    }

    /// An MPE configuration message on `ch`: only channel 1 (lower) or
    /// 16 (upper) configures a zone.
    fn mcm(&mut self, frame: usize, ch: u8, members: u8, out: &mut impl FnMut(Event)) {
        match ch {
            0 => self.configure(frame, Zone::Lower, members, out),
            15 => self.configure(frame, Zone::Upper, members, out),
            _ => self.unsupported += 1,
        }
    }

    /// RPN 0 (bend range) on `ch` as the CCs that say it, for the
    /// instrument's channel expression.
    fn bend_range_ccs(
        &mut self,
        frame: usize,
        ch: u8,
        semis: u8,
        cents: u8,
        out: &mut impl FnMut(Event),
    ) {
        for (cc, v) in [
            (CC_RPN_MSB, 0),
            (CC_RPN_LSB, 0),
            (CC_DATA_MSB, semis),
            (CC_DATA_LSB, cents),
            (CC_RPN_MSB, 127),
            (CC_RPN_LSB, 127),
        ] {
            out(expression(
                frame,
                ch,
                ExpressionKind::Cc {
                    cc,
                    value: f64::from(v.min(127)) / 127.0,
                },
            ));
        }
    }
}

fn note(
    frame: usize,
    kind: NoteKind,
    ch: u8,
    key: u8,
    id: i32,
    velocity: f64,
    tuning: f32,
) -> Event {
    Event::note(
        frame,
        NoteEvent {
            kind,
            key: i16::from(key),
            channel: i16::from(ch),
            velocity,
            note_id: id,
            tuning,
        },
    )
}

fn note_expression(
    frame: usize,
    ch: u8,
    key: u8,
    id: i32,
    kind: NoteExpressionKind,
    value: f32,
) -> Event {
    let note = NoteRef {
        note_id: id,
        channel: i16::from(ch),
        key: i16::from(key),
    };
    Event {
        frame,
        kind: EventKind::NoteExpression(NoteExpressionEvent::new(note, kind, value)),
    }
}

fn expression(frame: usize, ch: u8, kind: ExpressionKind) -> Event {
    Event::expression(
        frame,
        ExpressionEvent {
            channel: i16::from(ch),
            kind,
        },
    )
}

/// A 32-bit controller as 0..=1. A `legacy` (MIDI 1.0) one reads as
/// [`Event::from_midi`] reads its 7 bits (v / 127), so plain MIDI
/// through the decoder plays exactly as it always has.
fn unit(value: u32, legacy: bool) -> f64 {
    if legacy {
        f64::from(value >> 25) / 127.0
    } else {
        f64::from(value) / f64::from(u32::MAX)
    }
}

/// A 16-bit velocity as 0..=1 (a `legacy` one as v / 127).
fn unit16(value: u16, legacy: bool) -> f64 {
    if legacy {
        f64::from(value >> 9) / 127.0
    } else {
        ump::velocity(value)
    }
}

/// A 32-bit bend as −1..=1 (a `legacy` one as
/// [`ExpressionEvent::from_midi`] reads its 14 bits).
fn bend(value: u32, legacy: bool) -> f64 {
    if legacy {
        let v14 = (value >> 18) as i32;
        (f64::from(v14 - 8192) / if v14 >= 8192 { 8191.0 } else { 8192.0 }).clamp(-1.0, 1.0)
    } else {
        let d = i64::from(value) - 0x8000_0000;
        d as f64
            / if d >= 0 {
                0x7FFF_FFFF as f64
            } else {
                0x8000_0000u32 as f64
            }
    }
}

/// How an [`Encoder`] lays out its zone.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct EncoderConfig {
    /// Member channels in the lower zone, 1..=15.
    pub members: u8,
    /// The member bend range it configures, semitones (default 48;
    /// Bloom keeps one per insert).
    pub bend_range: f32,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            members: 15,
            bend_range: MEMBER_BEND_DEFAULT,
        }
    }
}

/// What an [`Encoder`] could not say in MPE: counts, for telemetry and
/// for tests that fail on any.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct EncoderCounts {
    /// Volume, pan, vibrato or expression: no MPE carrier.
    pub uncarried: u32,
    /// Pitch beyond the member bend range, held to it.
    pub clamped: u32,
    /// More notes sounding than the encoder tracks: the note played,
    /// its expression did not.
    pub untracked: u32,
    /// A note on that had to share a member channel (every channel
    /// busy): its expression moves its channel-mate too.
    pub shared: u32,
}

const TRACKED: usize = 64;

#[derive(Copy, Clone, Debug)]
struct Sent {
    /// Notes held on the channel.
    held: u8,
    /// When the channel's last note was released (least recently
    /// released goes first).
    released: u64,
    bend: u16,
    timbre: u8,
    pressure: u8,
}

#[derive(Copy, Clone, Debug)]
struct Tracked {
    live: bool,
    held: bool,
    note: NoteRef,
    channel: u8,
    key: u8,
    tuning: f32,
}

const UNTRACKED: Tracked = Tracked {
    live: false,
    held: false,
    note: NoteRef::ANY,
    channel: 0,
    key: 0,
    tuning: 0.0,
};

/// Stave events into MPE (lower zone) for a plugin that only speaks
/// MIDI 1.0: each note on its own member channel (least recently
/// released first), its pitch as the channel's bend, timbre as CC 74,
/// pressure as channel pressure; channel expression on the master
/// channel. The inverse of [`Decoder`] (a property test proves the
/// round trip).
#[derive(Clone, Debug)]
pub struct Encoder {
    config: EncoderConfig,
    channels: [Sent; 16],
    notes: [Tracked; TRACKED],
    clock: u64,
    counts: EncoderCounts,
}

const REST_SENT: Sent = Sent {
    held: 0,
    released: 0,
    bend: 8192,
    timbre: 0,
    pressure: 0,
};

impl Encoder {
    pub fn new(config: EncoderConfig) -> Self {
        let config = EncoderConfig {
            members: config.members.clamp(1, 15),
            ..config
        };
        Self {
            config,
            channels: [REST_SENT; 16],
            notes: [UNTRACKED; TRACKED],
            clock: 0,
            counts: EncoderCounts::default(),
        }
    }

    pub fn config(&self) -> EncoderConfig {
        self.config
    }

    pub fn counts(&self) -> EncoderCounts {
        self.counts
    }

    /// The counts, zeroed.
    pub fn take_counts(&mut self) -> EncoderCounts {
        core::mem::take(&mut self.counts)
    }

    /// The zone's setup, for when the plugin activates: the MPE
    /// configuration message and the member bend range (RPN 0), each
    /// RPN closed with the null RPN. Forgets every note.
    pub fn start(&mut self, out: &mut impl FnMut([u8; 3])) {
        let range = self.config.bend_range.clamp(0.0, 127.99);
        let (semis, cents) = (range as u8, ((range.fract() * 100.0).round() as u8).min(99));
        for (ch, rpn, msb, lsb) in [
            (0u8, 6u8, self.config.members, None),
            (1, 0, semis, Some(cents)),
        ] {
            out([0xB0 | ch, CC_RPN_MSB, 0]);
            out([0xB0 | ch, CC_RPN_LSB, rpn]);
            out([0xB0 | ch, CC_DATA_MSB, msb]);
            if let Some(lsb) = lsb {
                out([0xB0 | ch, CC_DATA_LSB, lsb]);
            }
            out([0xB0 | ch, CC_RPN_MSB, 127]);
            out([0xB0 | ch, CC_RPN_LSB, 127]);
        }
        self.channels = [REST_SENT; 16];
        self.notes = [UNTRACKED; TRACKED];
    }

    /// One event as MIDI 1.0 messages (in order, all at the event's
    /// frame).
    pub fn encode(&mut self, event: &Event, out: &mut impl FnMut([u8; 3])) {
        match event.kind {
            EventKind::Note(n) => match n.kind {
                NoteKind::On => self.note_on(&n, out),
                NoteKind::Off => self.note_off(
                    n.note_ref(),
                    (n.velocity.clamp(0.0, 1.0) * 127.0).round() as u8,
                    false,
                    out,
                ),
                NoteKind::Choke => self.note_off(n.note_ref(), 0, true, out),
            },
            EventKind::Expression(x) => out(ExpressionEvent { channel: 0, ..x }.to_midi()),
            EventKind::NoteExpression(x) => self.expression(&x, out),
        }
    }

    fn note_on(&mut self, n: &NoteEvent, out: &mut impl FnMut([u8; 3])) {
        self.clock += 1;
        let key = n.key.clamp(0, 127) as u8;
        // A free member channel, least recently released; else the one
        // with fewest notes held.
        let members = 1..=self.config.members;
        let channel = members
            .clone()
            .filter(|&c| self.channels[c as usize].held == 0)
            .min_by_key(|&c| self.channels[c as usize].released)
            .unwrap_or_else(|| {
                self.counts.shared += 1;
                members
                    .min_by_key(|&c| {
                        (
                            self.channels[c as usize].held,
                            self.channels[c as usize].released,
                        )
                    })
                    .unwrap_or(1)
            });
        // The channel's earlier notes stop following it.
        if self.channels[channel as usize].held == 0 {
            for t in self
                .notes
                .iter_mut()
                .filter(|t| t.live && t.channel == channel)
            {
                t.live = false;
            }
        }
        let note = NoteRef {
            note_id: n.note_id,
            channel: n.channel,
            key: n.key,
        };
        match self.notes.iter_mut().find(|t| !t.live) {
            Some(t) => {
                *t = Tracked {
                    live: true,
                    held: true,
                    note,
                    channel,
                    key,
                    tuning: n.tuning,
                }
            }
            None => self.counts.untracked += 1,
        }
        // The note's starting values, before it: a member channel keeps
        // the last note's, and a receiver starts the new one from them.
        let bend = self.bend(n.tuning);
        let s = &mut self.channels[channel as usize];
        if s.bend != bend {
            s.bend = bend;
            out([0xE0 | channel, (bend & 0x7F) as u8, (bend >> 7) as u8]);
        }
        if s.timbre != 0 {
            s.timbre = 0;
            out([0xB0 | channel, CC_TIMBRE, 0]);
        }
        if s.pressure != 0 {
            s.pressure = 0;
            out([0xD0 | channel, 0, 0]);
        }
        s.held += 1;
        // A zero MIDI 1.0 note-on is a note-off. Keep the high seven
        // bits nonzero, including when a caller supplies zero velocity.
        let velocity14 = ((n.velocity.clamp(0.0, 1.0) * 16_383.0).round() as u16).max(128);
        out([0xB0 | channel, 88, (velocity14 & 0x7F) as u8]);
        out([0x90 | channel, key, ((velocity14 >> 7) as u8).max(1)]);
    }

    fn note_off(
        &mut self,
        note: NoteRef,
        velocity: u8,
        choke: bool,
        out: &mut impl FnMut([u8; 3]),
    ) {
        self.clock += 1;
        for t in self.notes.iter_mut() {
            let hit = t.live
                && (t.held || choke)
                && note.matches(t.note.note_id, t.note.channel, t.note.key);
            if !hit {
                continue;
            }
            let s = &mut self.channels[t.channel as usize];
            if t.held {
                out([0x80 | t.channel, t.key, velocity.min(127)]);
                s.held = s.held.saturating_sub(1);
                s.released = self.clock;
                t.held = false;
            }
            if choke {
                t.live = false;
            }
        }
    }

    fn expression(&mut self, x: &NoteExpressionEvent, out: &mut impl FnMut([u8; 3])) {
        let range = self.config.bend_range;
        for i in 0..TRACKED {
            let t = self.notes[i];
            if !(t.live && x.note.matches(t.note.note_id, t.note.channel, t.note.key)) {
                continue;
            }
            let s = &mut self.channels[t.channel as usize];
            match x.kind {
                NoteExpressionKind::Pitch => {
                    let pitch = t.tuning + x.value;
                    if pitch.abs() > range {
                        self.counts.clamped += 1;
                    }
                    let bend = bend14(pitch, range);
                    if s.bend != bend {
                        s.bend = bend;
                        out([0xE0 | t.channel, (bend & 0x7F) as u8, (bend >> 7) as u8]);
                    }
                }
                NoteExpressionKind::Timbre => {
                    let v = seven(x.value);
                    if s.timbre != v {
                        s.timbre = v;
                        out([0xB0 | t.channel, CC_TIMBRE, v]);
                    }
                }
                NoteExpressionKind::Pressure => {
                    let v = seven(x.value);
                    if s.pressure != v {
                        s.pressure = v;
                        out([0xD0 | t.channel, v, 0]);
                    }
                }
                _ => {
                    self.counts.uncarried += 1;
                    return;
                }
            }
        }
    }

    fn bend(&mut self, semitones: f32) -> u16 {
        if semitones.abs() > self.config.bend_range {
            self.counts.clamped += 1;
        }
        bend14(semitones, self.config.bend_range)
    }
}

fn seven(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 127.0).round() as u8
}

/// `semitones` over a ±`range` bend as 14 bits (8192 at rest), the way
/// [`ExpressionEvent::to_midi`] writes a bend.
fn bend14(semitones: f32, range: f32) -> u16 {
    let v = if range > 0.0 {
        f64::from((semitones / range).clamp(-1.0, 1.0))
    } else {
        0.0
    };
    (8192.0 + v * if v >= 0.0 { 8191.0 } else { 8192.0 }).round() as u16
}

#[cfg(test)]
mod tests;
