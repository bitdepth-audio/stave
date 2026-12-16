//! Host-event translation: VST3 parameter-change queues and event
//! lists become the table's block-start values and the plugin's
//! typed `Event` stream.

use stave_core::event::NoteKind;
use stave_core::params::Params;
use stave_core::runtime::EventWriter;
use stave_core::{
    Event as StaveEvent, EventKind, NoteEvent, NoteExpressionEvent, NoteExpressionKind, NoteRef,
    ParamChange, ParamChangeKind,
};

use crate::host::{EventList, ParamChanges};
use crate::midi::MidiParams;
use crate::sys::*;

/// Every input param queue into `dst`, the block's timeline that
/// processor-owned controls run sample-accurately; the LAST point
/// becomes the table's target. Normalized on the wire (VST3), plain in
/// the store. An instrument's MIDI-controller params (`midi`) are not
/// the table's: their points become expression events in `expression`,
/// at their frames. Returns (written into `dst`, written into
/// `expression`, dropped for want of room).
pub(crate) fn drain_param_changes(
    changes: &ParamChanges<'_>,
    table: &dyn Params,
    dst: &mut [ParamChange],
    midi: &MidiParams,
    expression: &mut [StaveEvent],
) -> (usize, usize, u32) {
    let mut written = 0;
    let mut expressed = 0;
    let mut dropped = 0u32;
    for queue in changes.queues() {
        let id = queue.id();
        if midi.owns(id) {
            for (offset, value) in queue.points() {
                let Some(event) = midi.event(id, value) else {
                    continue;
                };
                match expression.get_mut(expressed) {
                    Some(slot) => {
                        *slot = StaveEvent::expression(offset.max(0) as usize, event);
                        expressed += 1;
                    }
                    None => dropped = dropped.saturating_add(1),
                }
                midi.set(id, value);
            }
            continue;
        }
        let Some(p) = table.by_id(stave_core::ParamId(id)) else {
            continue;
        };
        let mut last_plain = None;
        for (offset, value) in queue.points() {
            let offset = offset.max(0) as usize;
            let plain = p.denormalize(value);
            if let Some(slot) = dst.get_mut(written) {
                *slot = ParamChange {
                    id: stave_core::ParamId(id),
                    frame: offset,
                    value: plain,
                    kind: ParamChangeKind::Value,
                };
                written += 1;
            } else {
                dropped = dropped.saturating_add(1);
            }
            last_plain = Some(plain);
        }
        if let Some(plain) = last_plain {
            p.set_value(plain);
        }
    }
    (written, expressed, dropped)
}

/// `events` ordered by frame, in place and stable (expression drained
/// first stays ahead of a note on its frame); the standard sort may
/// allocate.
pub(crate) fn sort_events(events: &mut [StaveEvent]) {
    for i in 1..events.len() {
        let mut j = i;
        while j > 0 && events[j - 1].frame > events[j].frame {
            events.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// Note events into `out`: notes (a note on's tuning in cents becomes
/// [`tuning`](NoteEvent::tuning)), poly pressure, and note expression
/// values, each kind as the plugin declares it.
pub(crate) fn translate_input_events(events: &EventList<'_>, out: &mut EventWriter<'_>) {
    for ev in events.iter() {
        let frame = ev.sample_offset.max(0) as usize;
        let kind = match ev.r#type {
            EVENT_NOTE_ON => {
                // SAFETY: the type tag says the union holds a note-on.
                let n = unsafe { ev.data.note_on };
                EventKind::Note(NoteEvent {
                    kind: NoteKind::On,
                    key: n.pitch,
                    channel: n.channel,
                    velocity: n.velocity as f64,
                    note_id: n.note_id,
                    // VST3 tunes in cents.
                    tuning: n.tuning / 100.0,
                })
            }
            EVENT_NOTE_OFF => {
                // SAFETY: the type tag says the union holds a note-off.
                let n = unsafe { ev.data.note_off };
                EventKind::Note(NoteEvent {
                    kind: NoteKind::Off,
                    key: n.pitch,
                    channel: n.channel,
                    velocity: n.velocity as f64,
                    note_id: n.note_id,
                    tuning: 0.0,
                })
            }
            EVENT_POLY_PRESSURE => {
                // SAFETY: the type tag says the union holds poly pressure.
                let p = unsafe { ev.data.poly_pressure };
                let note = NoteRef {
                    note_id: p.note_id,
                    channel: p.channel,
                    key: p.pitch,
                };
                EventKind::NoteExpression(NoteExpressionEvent::new(
                    note,
                    NoteExpressionKind::Pressure,
                    p.pressure,
                ))
            }
            EVENT_NOTE_EXPRESSION_VALUE => {
                // SAFETY: the type tag says the union holds a note
                // expression value.
                let x = unsafe { ev.data.note_expression_value };
                let Some(kind) = crate::note_expression::kind_of(x.type_id) else {
                    // Text, phonemes, another plugin's custom types.
                    out.undeclared = out.undeclared.saturating_add(1);
                    continue;
                };
                let value = crate::note_expression::plain(kind, x.value);
                EventKind::NoteExpression(NoteExpressionEvent::new(
                    NoteRef::id(x.note_id),
                    kind,
                    value,
                ))
            }
            _ => continue,
        };
        out.push(StaveEvent { frame, kind });
    }
}
