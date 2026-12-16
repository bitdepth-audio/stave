//! Host-side `IEventList` — the note events handed to the plugin each
//! process call. Bounded and allocation-free: capacity is reserved at
//! load, and events past it are counted, not silently lost.

use std::ffi::c_void;
use std::ptr;

use stave_vst3_sys::{
    Event, EventData, IEventList, IEventListVtbl, INoteExpressionControllerVtbl,
    NoteExpressionTypeInfo, NoteExpressionValueEvent, NoteOffEvent, NoteOnEvent, PolyPressureEvent,
    Tresult, Tuid, EVENT_NOTE_EXPRESSION_VALUE, EVENT_NOTE_OFF, EVENT_NOTE_ON, EVENT_POLY_PRESSURE,
    IID_FUNKNOWN, IID_IEVENT_LIST, IID_INOTE_EXPRESSION_CONTROLLER, K_INTERNAL_ERROR,
    K_INVALID_ARGUMENT, K_NOT_IMPLEMENTED, K_NO_INTERFACE, K_RESULT_OK,
};

use stave_core::note_expression::vst3;
use stave_core::{EventKind, NoteExpressionKind, NoteKind};

use super::Com;

use super::host_entry;

/// Events one block can carry.
pub(crate) const CAPACITY: usize = 512;

#[repr(C)]
pub(crate) struct EventList {
    vtbl: *const IEventListVtbl,
    events: Vec<Event>,
    /// The note expression types the plugin declares
    /// (`INoteExpressionController`), read when it is opened.
    declared: Vec<NoteExpressionKind>,
}

/// What one block's [`EventList::set`] left out.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unsent {
    /// Past the list's capacity.
    pub dropped: usize,
    /// Note expression the plugin does not declare, or names no note id
    /// (VST3 addresses note expression by id only).
    pub uncarried: usize,
}

impl EventList {
    pub fn new() -> Box<Self> {
        Box::new(Self {
            vtbl: &VTBL,
            events: Vec::with_capacity(CAPACITY),
            declared: Vec::new(),
        })
    }

    /// The plugin's note expression types (main thread, at open).
    pub fn declare(&mut self, declared: Vec<NoteExpressionKind>) {
        self.declared = declared;
    }

    /// Replace the list with the notes and note expression of `events`.
    /// VST3 has no channel expression event: a controller reaches a
    /// plugin as a parameter change through its `IMidiMapping` (the
    /// processor's expression list), so it is skipped here. Per-note
    /// pressure goes as poly pressure (every VST3 instrument may take
    /// it); the other kinds as note expression values, for the types the
    /// plugin declares.
    pub fn set(&mut self, events: &[stave_core::Event]) -> Unsent {
        self.events.clear();
        let mut unsent = Unsent::default();
        if events.is_empty() {
            return unsent;
        }
        for e in events {
            let event = match e.kind {
                EventKind::Note(n) => to_vst3(e.frame, &n),
                EventKind::NoteExpression(x) if x.kind == NoteExpressionKind::Pressure => {
                    let poly_pressure = PolyPressureEvent {
                        channel: x.note.channel,
                        pitch: x.note.key,
                        pressure: x.value,
                        note_id: x.note.note_id,
                    };
                    at(e.frame, EVENT_POLY_PRESSURE, EventData { poly_pressure })
                }
                EventKind::NoteExpression(x)
                    if x.note.note_id >= 0 && self.declared.contains(&x.kind) =>
                {
                    let note_expression_value = NoteExpressionValueEvent {
                        type_id: vst3::type_id(x.kind),
                        note_id: x.note.note_id,
                        value: vst3::normalized(x.kind, x.value),
                    };
                    at(
                        e.frame,
                        EVENT_NOTE_EXPRESSION_VALUE,
                        EventData {
                            note_expression_value,
                        },
                    )
                }
                EventKind::NoteExpression(_) => {
                    unsent.uncarried += 1;
                    continue;
                }
                _ => continue,
            };
            if self.events.len() == CAPACITY {
                unsent.dropped += 1;
            } else {
                self.events.push(event);
            }
        }
        unsent
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn as_raw(&mut self) -> *mut IEventList {
        (self as *mut Self).cast()
    }
}

/// The note expression kinds the plugin behind `controller` declares
/// on its first event bus (none without `INoteExpressionController`).
/// Main thread.
///
/// # Safety
/// `controller` is a live edit controller.
pub(crate) unsafe fn declared_note_expressions<V>(controller: &Com<V>) -> Vec<NoteExpressionKind> {
    // SAFETY: the vtable IID_INOTE_EXPRESSION_CONTROLLER names.
    let Some(ne) = (unsafe {
        controller.query::<INoteExpressionControllerVtbl>(&IID_INOTE_EXPRESSION_CONTROLLER)
    }) else {
        return Vec::new();
    };
    // SAFETY: the interface's own method on the live object.
    let count = unsafe { (ne.vtbl().get_note_expression_count)(ne.as_ptr(), 0, 0) }.clamp(0, 64);
    (0..count)
        .filter_map(|i| {
            // SAFETY: all-zero is a valid info (integers and arrays).
            let mut info = unsafe { std::mem::zeroed::<NoteExpressionTypeInfo>() };
            // SAFETY: as above; `info` is writable.
            let r =
                unsafe { (ne.vtbl().get_note_expression_info)(ne.as_ptr(), 0, 0, i, &mut info) };
            (r == K_RESULT_OK)
                .then(|| vst3::kind_of(info.type_id))
                .flatten()
        })
        .collect()
}

fn at(frame: usize, r#type: u16, data: EventData) -> Event {
    Event {
        bus_index: 0,
        sample_offset: i32::try_from(frame).unwrap_or(i32::MAX),
        ppq_position: 0.0,
        flags: 0,
        r#type,
        data,
    }
}

/// A stave note at `frame` as VST3's (a choke, which VST3 lacks, is an
/// off; tuning is in cents).
fn to_vst3(frame: usize, n: &stave_core::NoteEvent) -> Event {
    let (r#type, data) = if n.kind == NoteKind::On {
        let note_on = NoteOnEvent {
            channel: n.channel,
            pitch: n.key,
            tuning: n.tuning * 100.0,
            velocity: n.velocity as f32,
            length: 0,
            note_id: n.note_id,
        };
        (EVENT_NOTE_ON, EventData { note_on })
    } else {
        let note_off = NoteOffEvent {
            channel: n.channel,
            pitch: n.key,
            velocity: n.velocity as f32,
            note_id: n.note_id,
            tuning: 0.0,
        };
        (EVENT_NOTE_OFF, EventData { note_off })
    };
    at(frame, r#type, data)
}

static VTBL: IEventListVtbl = IEventListVtbl {
    query_interface,
    add_ref,
    release,
    get_event_count,
    get_event,
    add_event,
};

/// # Safety
/// `this` is an `EventList` this module handed to `process`, alive for
/// the call.
unsafe fn list<'a>(this: *mut IEventList) -> &'a EventList {
    // SAFETY: this function's contract.
    unsafe { &*(this as *const EventList) }
}

// The callbacks below are called by the plugin with the list this module
// handed out (`this`), under the SDK's contract for their other pointers.

unsafe extern "C" fn query_interface(
    this: *mut IEventList,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    host_entry(K_INTERNAL_ERROR, || {
        // SAFETY: SDK: null or valid.
        let (Some(&iid), Some(obj)) = (unsafe { iid.as_ref() }, unsafe { obj.as_mut() }) else {
            return K_INVALID_ARGUMENT;
        };
        let hit = iid == IID_FUNKNOWN || iid == IID_IEVENT_LIST;
        *obj = if hit { this.cast() } else { ptr::null_mut() };
        if hit {
            K_RESULT_OK
        } else {
            K_NO_INTERFACE
        }
    })
}

unsafe extern "C" fn add_ref(_this: *mut IEventList) -> u32 {
    1 // host-owned for the duration of one process call
}
unsafe extern "C" fn release(_this: *mut IEventList) -> u32 {
    1
}

unsafe extern "C" fn get_event_count(this: *mut IEventList) -> i32 {
    host_entry(0, || {
        // SAFETY: `this` is ours (see above).
        unsafe { list(this) }.events.len() as i32
    })
}

unsafe extern "C" fn get_event(this: *mut IEventList, index: i32, event: *mut Event) -> Tresult {
    host_entry(K_INTERNAL_ERROR, || {
        if event.is_null() {
            return K_INVALID_ARGUMENT;
        }
        // SAFETY: `this` is ours (see above).
        let list = unsafe { list(this) };
        match usize::try_from(index).ok().and_then(|i| list.events.get(i)) {
            Some(e) => {
                // SAFETY: SDK: writable. A raw write: the plugin's `Event`
                // may be uninitialized.
                unsafe { event.write(*e) };
                K_RESULT_OK
            }
            None => K_INVALID_ARGUMENT,
        }
    })
}

unsafe extern "C" fn add_event(_this: *mut IEventList, _event: *mut Event) -> Tresult {
    K_NOT_IMPLEMENTED // input list: the plugin only reads
}

// Every `unsafe` block in these tests plays the plugin: it calls this
// module's C ABI with pointers the test owns.
#[cfg(test)]
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::*;

    fn read(list: &mut EventList) -> Vec<(u16, i32, i16)> {
        let raw = list.as_raw();
        let vt = unsafe { &**(raw as *const *const IEventListVtbl) };
        (0..unsafe { (vt.get_event_count)(raw) })
            .map(|i| {
                let mut e: Event = unsafe { std::mem::zeroed() };
                assert_eq!(unsafe { (vt.get_event)(raw, i, &mut e) }, K_RESULT_OK);
                (e.r#type, e.sample_offset, unsafe { e.data.note_on.pitch })
            })
            .collect()
    }

    use stave_core::NoteEvent;

    fn on() -> stave_core::Event {
        stave_core::Event::note(0, NoteEvent::on(60, 0.8))
    }

    #[test]
    fn converts_on_and_off_with_offsets() {
        let mut l = EventList::new();
        let off = stave_core::Event::note(100, NoteEvent::off(60, 0.8));
        let unsent = l.set(&[stave_core::Event { frame: 3, ..on() }, off]);
        assert_eq!(unsent, Unsent::default());
        assert_eq!(
            read(&mut l),
            vec![(EVENT_NOTE_ON, 3, 60), (EVENT_NOTE_OFF, 100, 60)]
        );
    }

    #[test]
    fn overflow_is_counted() {
        let mut l = EventList::new();
        let notes = vec![on(); CAPACITY + 5];
        assert_eq!(l.set(&notes).dropped, 5);
        assert_eq!(read(&mut l).len(), CAPACITY);
    }

    #[test]
    fn note_expression_goes_as_values_and_poly_pressure() {
        use stave_core::NoteRef;
        let mut l = EventList::new();
        l.declare(vec![NoteExpressionKind::Pitch]);
        let x = |kind, value| stave_core::Event::note_expression(5, NoteRef::id(9), kind, value);
        let unsent = l.set(&[
            stave_core::Event::note(0, NoteEvent::on(60, 0.8).with_id(9).with_tuning(0.25)),
            x(NoteExpressionKind::Pitch, 12.0),
            x(NoteExpressionKind::Pressure, 0.5),
            x(NoteExpressionKind::Timbre, 0.5),
            stave_core::Event::note_expression(
                5,
                NoteRef::key(0, 60),
                NoteExpressionKind::Pitch,
                1.0,
            ),
        ]);
        assert_eq!(
            unsent,
            Unsent {
                dropped: 0,
                uncarried: 2
            },
            "undeclared timbre, and a pitch by key alone"
        );
        let raw = l.as_raw();
        let vt = unsafe { &**(raw as *const *const IEventListVtbl) };
        let get = |i| {
            let mut e: Event = unsafe { std::mem::zeroed() };
            assert_eq!(unsafe { (vt.get_event)(raw, i, &mut e) }, K_RESULT_OK);
            e
        };
        assert_eq!(unsafe { get(0).data.note_on.tuning }, 25.0, "cents");
        let v = unsafe { get(1).data.note_expression_value };
        assert_eq!(
            (get(1).r#type, v.type_id, v.note_id, v.value),
            (EVENT_NOTE_EXPRESSION_VALUE, vst3::TUNING, 9, 0.55)
        );
        let p = unsafe { get(2).data.poly_pressure };
        assert_eq!(
            (get(2).r#type, p.note_id, p.pressure),
            (EVENT_POLY_PRESSURE, 9, 0.5)
        );
    }

    #[test]
    fn bad_indices_are_refused() {
        let mut l = EventList::new();
        l.set(&[on()]);
        let raw = l.as_raw();
        let vt = unsafe { &**(raw as *const *const IEventListVtbl) };
        let mut e: Event = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { (vt.get_event)(raw, 1, &mut e) },
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { (vt.get_event)(raw, -1, &mut e) },
            K_INVALID_ARGUMENT
        );
        assert_eq!(
            unsafe { (vt.get_event)(raw, 0, ptr::null_mut()) },
            K_INVALID_ARGUMENT
        );
    }
}
