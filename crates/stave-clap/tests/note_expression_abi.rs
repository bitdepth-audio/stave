//! Per-note expression into a CLAP plugin, every way a host sends it:
//! CLAP note expressions, MPE over `CLAP_EVENT_MIDI`, and MIDI 2.0 over
//! `CLAP_EVENT_MIDI2`. The plugin sees one event model, only the kinds
//! it declares, and the note port declares the dialects; the process
//! call allocates nothing.

// Every `unsafe` block here plays the host: it calls the plugin's C ABI
// with pointers this file owns, under clap.h's contract.
#![allow(clippy::undocumented_unsafe_blocks)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

use stave_clap::sys::*;
use stave_core::runtime::Erased;
use stave_core::{Block, Event, EventKind, Info, NoteExpressionKind, NoteKind, Telemetry};

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ARMED.try_with(|armed| {
            if armed.get() {
                COUNT.with(|c| c.set(c.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// The events the plugin's last block held (room reserved up front).
static SEEN: Mutex<Vec<Event>> = Mutex::new(Vec::new());

struct Expressive;

impl Erased for Expressive {
    const INFO: Info = Info {
        id: "com.stave.test.expressive-clap",
        name: "Expressive (CLAP)",
        vendor: "stave tests",
        description: "note expression fixture",
        features: &[],
        ..Info::INSTRUMENT
    };
    const LAYOUTS: &'static [stave_core::Layout] = &[stave_core::Layout::INSTRUMENT];
    const NOTE_EXPRESSIONS: &'static [NoteExpressionKind] =
        &[NoteExpressionKind::Pitch, NoteExpressionKind::Timbre];

    fn new(_telemetry: &Telemetry) -> Self {
        SEEN.lock().unwrap().reserve(256);
        Self
    }
    fn process(&mut self, block: &mut Block<'_>) {
        let mut seen = SEEN.lock().unwrap();
        seen.clear();
        seen.extend_from_slice(block.events());
    }
}

impl stave_clap::wrapper::ClapExport for Expressive {}

stave_clap::export_clap!(Expressive);

/// A host's event list: each event its own bytes, header first.
struct Events(Vec<Vec<u64>>);

impl Events {
    fn push<T: Copy>(&mut self, event: T) {
        let mut bytes = vec![0u64; size_of::<T>().div_ceil(8)];
        unsafe { ptr::write(bytes.as_mut_ptr().cast::<T>(), event) };
        self.0.push(bytes);
    }
}

unsafe extern "C" fn events_size(list: *const ClapInputEvents) -> u32 {
    unsafe { (*((*list).ctx as *const Events)).0.len() as u32 }
}

unsafe extern "C" fn events_get(
    list: *const ClapInputEvents,
    index: u32,
) -> *const ClapEventHeader {
    let events = unsafe { &*((*list).ctx as *const Events) };
    events
        .0
        .get(index as usize)
        .map_or(ptr::null(), |e| e.as_ptr().cast())
}

fn header<T>(time: u32, kind: u16) -> ClapEventHeader {
    ClapEventHeader {
        size: size_of::<T>() as u32,
        time,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        r#type: kind,
        flags: 0,
    }
}

fn note_on(time: u32, note_id: i32, key: i16) -> ClapEventNote {
    ClapEventNote {
        header: header::<ClapEventNote>(time, CLAP_EVENT_NOTE_ON),
        note_id,
        port_index: 0,
        channel: 0,
        key,
        velocity: 1.0,
    }
}

fn expression(time: u32, note_id: i32, expression_id: i32, value: f64) -> ClapEventNoteExpression {
    ClapEventNoteExpression {
        header: header::<ClapEventNoteExpression>(time, CLAP_EVENT_NOTE_EXPRESSION),
        expression_id,
        note_id,
        port_index: 0,
        channel: -1,
        key: -1,
        value,
    }
}

fn midi(time: u32, data: [u8; 3]) -> ClapEventMidi {
    ClapEventMidi {
        header: header::<ClapEventMidi>(time, CLAP_EVENT_MIDI),
        port_index: 0,
        data,
    }
}

fn midi2(time: u32, words: [u32; 2]) -> ClapEventMidi2 {
    ClapEventMidi2 {
        header: header::<ClapEventMidi2>(time, CLAP_EVENT_MIDI2),
        port_index: 0,
        data: [words[0], words[1], 0, 0],
    }
}

const FRAMES: usize = 64;

/// One block of `events` through the plugin's C ABI; what it saw.
unsafe fn run(plugin: *const ClapPlugin, events: &Events) -> (Vec<Event>, usize) {
    let list = ClapInputEvents {
        ctx: events as *const Events as *mut c_void,
        size: Some(events_size),
        get: Some(events_get),
    };
    let mut out_l = vec![0.0f32; FRAMES];
    let mut out_r = vec![0.0f32; FRAMES];
    let mut outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
    let mut out_buf = ClapAudioBuffer {
        data32: outs.as_mut_ptr(),
        data64: ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let process = ClapProcess {
        steady_time: -1,
        frames_count: FRAMES as u32,
        transport: ptr::null(),
        audio_inputs: ptr::null(),
        audio_outputs: &mut out_buf,
        audio_inputs_count: 0,
        audio_outputs_count: 1,
        in_events: &list,
        out_events: ptr::null(),
    };
    let process_fn = unsafe { (*plugin).process.unwrap() };
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    assert_eq!(
        unsafe { process_fn(plugin, &process) },
        CLAP_PROCESS_CONTINUE
    );
    ARMED.with(|a| a.set(false));
    (SEEN.lock().unwrap().clone(), COUNT.with(Cell::get))
}

fn expressions(events: &[Event]) -> Vec<(i32, NoteExpressionKind, f32)> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::NoteExpression(x) => Some((x.note.note_id, x.kind, x.value)),
            _ => None,
        })
        .collect()
}

#[test]
fn every_dialect_reaches_the_plugin_as_one_model() {
    unsafe {
        let factory = (clap_entry.get_factory.unwrap())(CLAP_PLUGIN_FACTORY_ID.as_ptr())
            .cast::<ClapPluginFactory>();
        let plugin = ((*factory).create_plugin.unwrap())(
            factory,
            ptr::null(),
            c"com.stave.test.expressive-clap".as_ptr(),
        );
        assert!(((*plugin).init.unwrap())(plugin));
        assert!(((*plugin).activate.unwrap())(
            plugin,
            48_000.0,
            1,
            FRAMES as u32
        ));

        // The note port takes MPE and MIDI 2.0 as well as CLAP's own.
        let ports = &*((*plugin).get_extension.unwrap())(plugin, CLAP_EXT_NOTE_PORTS.as_ptr())
            .cast::<ClapPluginNotePorts>();
        let mut info: ClapNotePortInfo = std::mem::zeroed();
        assert!((ports.get.unwrap())(plugin, 0, true, &mut info));
        let all = CLAP_NOTE_DIALECT_CLAP
            | CLAP_NOTE_DIALECT_MIDI
            | CLAP_NOTE_DIALECT_MIDI_MPE
            | CLAP_NOTE_DIALECT_MIDI2;
        assert_eq!(info.supported_dialects, all);

        // CLAP note expressions: tuning is Pitch, brightness Timbre;
        // pressure, undeclared, never arrives.
        let mut clap = Events(Vec::new());
        clap.push(note_on(0, 7, 60));
        clap.push(expression(3, 7, CLAP_NOTE_EXPRESSION_TUNING, 2.0));
        clap.push(expression(3, 7, CLAP_NOTE_EXPRESSION_BRIGHTNESS, 0.5));
        clap.push(expression(4, 7, CLAP_NOTE_EXPRESSION_PRESSURE, 1.0));
        let (seen, allocations) = run(plugin, &clap);
        assert_eq!(
            expressions(&seen),
            [
                (7, NoteExpressionKind::Pitch, 2.0),
                (7, NoteExpressionKind::Timbre, 0.5)
            ]
        );
        assert_eq!((seen[1].frame, allocations), (3, 0));

        // MPE: the lower zone configured, a note on member channel 2,
        // bent a whole member range up.
        let mut mpe = Events(Vec::new());
        for (t, data) in [
            (0, [0xB0, 101, 0]),
            (0, [0xB0, 100, 6]),
            (0, [0xB0, 6, 15]),
            (1, [0x91, 64, 100]),
            (2, [0xE1, 0x7F, 0x7F]),
        ] {
            mpe.push(midi(t, data));
        }
        let (seen, allocations) = run(plugin, &mpe);
        let on = seen
            .iter()
            .find_map(|e| e.as_note().filter(|n| n.kind == NoteKind::On))
            .expect("the member note");
        assert_eq!((on.channel, on.key), (1, 64));
        assert_eq!(
            expressions(&seen),
            [(on.note_id, NoteExpressionKind::Pitch, 48.0)]
        );
        assert_eq!(allocations, 0);

        // MIDI 2.0: a note on at 60.5 semitones (the pitch 7.9 attribute)
        // and a per-note timbre.
        let mut ump = Events(Vec::new());
        ump.push(midi2(5, [0x4092_3C03, 0xFFFF_7900]));
        ump.push(midi2(6, [0x4012_3C4A, 0x8000_0000]));
        let (seen, allocations) = run(plugin, &ump);
        let on = seen[0].as_note().unwrap();
        assert_eq!(
            (on.key, on.tuning, on.velocity, seen[0].frame),
            (60, 0.5, 1.0, 5)
        );
        assert_eq!(
            expressions(&seen),
            [(on.note_id, NoteExpressionKind::Timbre, 0.5)]
        );
        assert_eq!(allocations, 0);

        ((*plugin).deactivate.unwrap())(plugin);
        ((*plugin).destroy.unwrap())(plugin);
    }
}
