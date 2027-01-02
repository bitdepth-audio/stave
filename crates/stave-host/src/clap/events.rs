//! One block's input events in CLAP's form: notes as
//! `CLAP_EVENT_NOTE_ON/OFF/CHOKE` on note port 0, parameter changes as
//! `CLAP_EVENT_PARAM_VALUE` (plain values), expression (control changes,
//! pitch bend, channel pressure) as `CLAP_EVENT_MIDI` MIDI 1.0 bytes on
//! note port 0, each at its sample offset, merged in time order (on the
//! same frame: changes, then expression, then notes, so a note sounds
//! with the controls set at its frame). The buffer's room is fixed
//! when the plugin is opened; an event past it is counted, not
//! allocated for. A block with the song's harmony starts with it, one
//! event in stave's harmony space at frame 0
//! ([`HarmonyContext::CLAP_EVENT_SPACE`]).

use clack_host::events::event_types::{
    MidiEvent, NoteChokeEvent, NoteExpressionEvent, NoteExpressionType, NoteOffEvent, NoteOnEvent,
    ParamValueEvent,
};
use clack_host::prelude::*;
use clack_host::utils::Cookie;
use clap_sys::events::clap_event_header;
use stave_core::{Event, EventKind, HarmonyContext, NoteExpressionKind, NoteKind};

use super::host::HARMONY_SPACE;

use crate::realtime::{Expression, MidiOut, ParamChange, ParamInfo};

/// A preallocated CLAP event list.
pub(crate) struct EventQueue {
    buffer: EventBuffer,
    capacity: usize,
    /// For a plugin whose note port speaks only MIDI: its notes (and,
    /// with MPE on, per-note expression) as `CLAP_EVENT_MIDI`.
    midi: Option<MidiOut>,
    /// The song's harmony for the next [`fill`](Self::fill).
    harmony: Option<HarmonyContext>,
}

/// A [`HarmonyContext`] as a CLAP event in [`HARMONY_SPACE`].
#[repr(C)]
struct HarmonyEvent {
    header: clap_event_header,
    bytes: [u8; 8],
}

impl HarmonyEvent {
    fn new(h: &HarmonyContext) -> Self {
        Self {
            header: clap_event_header {
                size: size_of::<Self>() as u32,
                time: 0,
                space_id: HARMONY_SPACE,
                type_: HarmonyContext::CLAP_EVENT_TYPE,
                flags: 0,
            },
            bytes: h.to_bytes(),
        }
    }
}

impl AsRef<UnknownEvent> for HarmonyEvent {
    fn as_ref(&self) -> &UnknownEvent {
        // SAFETY: `repr(C)`: the header comes first and its `size` covers
        // the whole struct, which the pointer (from `self`, not the
        // header field) spans.
        unsafe { UnknownEvent::from_raw(std::ptr::from_ref(self).cast()) }
    }
}

impl EventQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: EventBuffer::with_capacity(capacity),
            capacity,
            midi: None,
            harmony: None,
        }
    }

    /// The song's harmony the following blocks start with (`None`: no
    /// harmony event).
    pub fn set_harmony(&mut self, harmony: Option<HarmonyContext>) {
        self.harmony = harmony;
    }

    /// Notes as MIDI 1.0, for a plugin that takes no CLAP note events.
    pub fn midi_only(mut self, midi_only: bool) -> Self {
        self.midi = midi_only.then(MidiOut::default);
        self
    }

    /// Per-note expression as MPE (`Some`) for a MIDI-only plugin; a
    /// plugin taking CLAP note events gets note expressions instead.
    pub fn set_mpe(&mut self, mpe: Option<stave_core::mpe::EncoderConfig>) {
        if self.midi.is_some() {
            self.midi = Some(MidiOut::new(mpe));
        }
    }

    /// Per-note expression a MIDI-only plugin could not be sent.
    pub fn uncarried(&self) -> u64 {
        self.midi.as_ref().map_or(0, |m| m.uncarried)
    }

    pub fn input(&self) -> InputEvents<'_> {
        self.buffer.as_input()
    }

    fn push<E: AsRef<UnknownEvent>>(&mut self, event: &E) -> bool {
        if self.buffer.len() as usize >= self.capacity {
            return false;
        }
        self.buffer.push(event);
        true
    }

    /// Fill with one `n`-frame block's notes, changes and expression
    /// (frames past the block clamp to its last frame). `ids`/`params`
    /// describe every param by index. Returns the events that did not
    /// fit or named no param.
    pub fn fill(
        &mut self,
        notes: &[Event],
        changes: &[ParamChange],
        expression: &[Expression],
        ids: &[Option<ClapId>],
        params: &[ParamInfo],
        n: u32,
    ) -> u32 {
        self.buffer.clear();
        let last = n.saturating_sub(1);
        let mut dropped = 0;
        if let Some(h) = self.harmony {
            dropped += u32::from(!self.push(&HarmonyEvent::new(&h)));
        }
        let (mut i, mut j, mut k) = (0, 0, 0);
        loop {
            // Earliest first; on a tie, the stream listed first.
            let next = [
                changes.get(j).map(|c| c.frame),
                expression.get(k).map(|x| x.frame),
                notes.get(i).map(|e| e.frame as u32),
            ]
            .into_iter()
            .enumerate()
            .filter_map(|(s, f)| Some((f?.min(last), s)))
            .min();
            let Some((time, stream)) = next else { break };
            let ok = match stream {
                0 => {
                    j += 1;
                    self.push_change(changes[j - 1], time, ids, params)
                }
                1 => {
                    k += 1;
                    self.push(&MidiEvent::new(time, 0, expression[k - 1].midi()))
                }
                _ => {
                    i += 1;
                    self.push_note(&notes[i - 1], time)
                }
            };
            if !ok {
                dropped += 1;
            }
        }
        dropped
    }

    fn push_change(
        &mut self,
        c: ParamChange,
        time: u32,
        ids: &[Option<ClapId>],
        params: &[ParamInfo],
    ) -> bool {
        let index = c.index as usize;
        let (Some(Some(id)), Some(p)) = (ids.get(index), params.get(index)) else {
            return false;
        };
        let value = p.linear_plain(c.value);
        self.push(&ParamValueEvent::new(
            time,
            *id,
            Pckn::match_all(),
            value,
            Cookie::empty(),
        ))
    }

    fn push_note(&mut self, e: &Event, time: u32) -> bool {
        if let Some(mut midi) = self.midi.take() {
            let mut ok = true;
            midi.event(e, &mut |bytes| {
                ok &= self.push(&MidiEvent::new(time, 0, bytes))
            });
            self.midi = Some(midi);
            return ok;
        }
        let n = match e.kind {
            EventKind::Note(n) => n,
            // Expression among the notes goes as MIDI, as the expression
            // list does.
            EventKind::Expression(x) => return self.push(&MidiEvent::new(time, 0, x.to_midi())),
            EventKind::NoteExpression(x) => {
                let pckn = Pckn::from_raw(0, x.note.channel, x.note.key, x.note.note_id);
                return self.push(&NoteExpressionEvent::new(
                    time,
                    pckn,
                    clap_expression(x.kind),
                    f64::from(x.value),
                ));
            }
            // A kind stave-host does not know yet is not sent.
            _ => return true,
        };
        let pckn = Pckn::from_raw(0, n.channel, n.key, n.note_id);
        match n.kind {
            // CLAP's note on has no tuning: a tuned note starts with its
            // tuning expression on the same frame.
            NoteKind::On if n.tuning != 0.0 => {
                self.push(&NoteOnEvent::new(time, pckn, n.velocity))
                    && self.push(&NoteExpressionEvent::new(
                        time,
                        pckn,
                        NoteExpressionType::Tuning,
                        f64::from(n.tuning),
                    ))
            }
            NoteKind::On => self.push(&NoteOnEvent::new(time, pckn, n.velocity)),
            NoteKind::Off => self.push(&NoteOffEvent::new(time, pckn, n.velocity)),
            NoteKind::Choke => self.push(&NoteChokeEvent::new(time, pckn)),
        }
    }
}

/// A stave note expression as CLAP's: the same seven, the same units
/// (Pitch is CLAP's tuning in semitones, Timbre its brightness).
fn clap_expression(kind: NoteExpressionKind) -> NoteExpressionType {
    match kind {
        NoteExpressionKind::Pitch => NoteExpressionType::Tuning,
        NoteExpressionKind::Timbre => NoteExpressionType::Brightness,
        NoteExpressionKind::Pressure => NoteExpressionType::Pressure,
        NoteExpressionKind::Volume => NoteExpressionType::Volume,
        NoteExpressionKind::Pan => NoteExpressionType::Pan,
        NoteExpressionKind::Vibrato => NoteExpressionType::Vibrato,
        NoteExpressionKind::Expression => NoteExpressionType::Expression,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::param::test_param;
    use stave_core::NoteEvent;

    #[test]
    fn merges_notes_and_changes_in_time_order_within_capacity() {
        let params = vec![ParamInfo::from(test_param("g", 0.0, 10.0))];
        let ids = [ClapId::from_raw(7)];
        let notes = [
            Event::note(4, NoteEvent::on(60, 1.0)),
            Event::note(9, NoteEvent::off(60, 0.0)),
        ];
        let changes = [ParamChange::new(4, 0, 0.5), ParamChange::new(20, 0, 1.0)];
        let mut q = EventQueue::new(8);
        assert_eq!(q.fill(&notes, &changes, &[], &ids, &params, 16), 0);
        let input = q.input();
        let times: Vec<u32> = input.iter().map(|e| e.header().time()).collect();
        assert_eq!(
            times,
            [4, 4, 9, 15],
            "the late change clamps to the last frame"
        );
        let first = input
            .iter()
            .next()
            .unwrap()
            .as_event::<ParamValueEvent>()
            .unwrap();
        assert_eq!(
            (first.param_id(), first.value()),
            (ClapId::from_raw(7), 5.0)
        );
        let mut small = EventQueue::new(2);
        assert_eq!(small.fill(&notes, &changes, &[], &ids, &params, 16), 2);
    }

    #[test]
    fn the_harmony_leads_the_block_in_its_own_space() {
        let notes = [Event::note(0, NoteEvent::on(60, 1.0))];
        let h = HarmonyContext::new(
            stave_harmony::parse_key("D minor").ok(),
            Some(&stave_harmony::parse("Am7/G").unwrap()),
        );
        let mut q = EventQueue::new(8);
        q.fill(&notes, &[], &[], &[], &[], 16);
        assert_eq!(q.input().iter().count(), 1, "no harmony, no event");
        q.set_harmony(Some(h));
        assert_eq!(q.fill(&notes, &[], &[], &[], &[], 16), 0);
        let input = q.input();
        let first = input.iter().next().unwrap();
        let header = first.header();
        assert_eq!(header.time(), 0);
        assert_eq!(header.space_id().map(|s| s.id()), Some(HARMONY_SPACE));
        assert_eq!(header.type_id(), HarmonyContext::CLAP_EVENT_TYPE);
        let bytes: [u8; 8] = first.as_bytes()[16..].try_into().unwrap();
        assert_eq!(HarmonyContext::from_bytes(bytes), Some(h));
        assert!(input
            .iter()
            .nth(1)
            .unwrap()
            .as_event::<NoteOnEvent>()
            .is_some());
    }

    #[test]
    fn expression_goes_as_midi_between_changes_and_notes() {
        use crate::realtime::ExpressionKind;
        let params = vec![ParamInfo::from(test_param("g", 0.0, 10.0))];
        let ids = [ClapId::from_raw(7)];
        let notes = [Event::note(4, NoteEvent::on(60, 1.0))];
        let changes = [ParamChange::new(4, 0, 0.5)];
        let expression = [
            Expression::new(4, 0, ExpressionKind::Cc { cc: 64, value: 1.0 }),
            Expression::new(2, 0, ExpressionKind::PitchBend(0.0)),
        ];
        // (sorted input is the contract; this checks the merge, not a sort)
        let expression = [expression[1], expression[0]];
        let mut q = EventQueue::new(8);
        assert_eq!(q.fill(&notes, &changes, &expression, &ids, &params, 16), 0);
        let input = q.input();
        let got: Vec<(u32, Option<[u8; 3]>, bool)> = input
            .iter()
            .map(|e| {
                (
                    e.header().time(),
                    e.as_event::<MidiEvent>().map(|m| m.data()),
                    e.as_event::<NoteOnEvent>().is_some(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (2, Some([0xE0, 0, 64]), false),
                (4, None, false),
                (4, Some([0xB0, 64, 127]), false),
                (4, None, true),
            ]
        );
    }

    #[test]
    fn a_midi_only_plugin_gets_notes_as_midi_and_with_mpe_each_notes_bend() {
        use stave_core::{NoteExpressionKind, NoteRef};
        let notes = [
            Event::note(1, NoteEvent::on(60, 1.0).with_id(3)),
            Event::note_expression(2, NoteRef::id(3), NoteExpressionKind::Pitch, 2.0),
        ];
        let midi = |q: &EventQueue| -> Vec<(u32, [u8; 3])> {
            q.input()
                .iter()
                .filter_map(|e| Some((e.header().time(), e.as_event::<MidiEvent>()?.data())))
                .collect()
        };
        let mut plain = EventQueue::new(32).midi_only(true);
        assert_eq!(plain.fill(&notes, &[], &[], &[], &[], 16), 0);
        assert_eq!(
            midi(&plain),
            [(1, [0xB0, 88, 127]), (1, [0x90, 60, 127])],
            "plain MIDI carries the high-resolution velocity prefix"
        );
        assert_eq!(
            plain.uncarried(),
            1,
            "no MPE: the bend is counted, not sent"
        );

        let mut mpe = EventQueue::new(32).midi_only(true);
        mpe.set_mpe(Some(stave_core::mpe::EncoderConfig::default()));
        mpe.fill(&notes, &[], &[], &[], &[], 16);
        let sent = midi(&mpe);
        assert!(
            sent.contains(&(1, [0x91, 60, 127])),
            "the note on member channel 2: {sent:?}"
        );
        let bend = sent.iter().find(|(_, b)| b[0] == 0xE1).expect("its bend");
        assert_eq!(bend.0, 2);
        assert_eq!(mpe.uncarried(), 0);
        // A plugin taking CLAP notes is not switched by MPE.
        let mut clap = EventQueue::new(32);
        clap.set_mpe(Some(stave_core::mpe::EncoderConfig::default()));
        clap.fill(&notes, &[], &[], &[], &[], 16);
        assert!(midi(&clap).is_empty());
    }
}
