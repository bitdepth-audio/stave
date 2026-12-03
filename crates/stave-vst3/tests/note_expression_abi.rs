//! VST3 note expression, through the real COM path: the controller
//! declares the plugin's kinds (`INoteExpressionController`) and maps a
//! host's physical controls onto them
//! (`INoteExpressionPhysicalUIMapping`, how Cubase and Live play MPE
//! into VST3); the processor turns note expression values, poly
//! pressure and a note on's tuning into stave's model, and leaves out
//! what the plugin does not declare.

// Every `unsafe` block here plays the host: it calls the plugin's COM
// ABI with pointers this file owns, under the VST3 SDK's contract.
#![allow(clippy::undocumented_unsafe_blocks)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr;

use stave_core::runtime::Erased;
use stave_core::{Block, Event, EventKind, Info, Layout, NoteExpressionKind, Telemetry};
use stave_vst3::sys::*;
use stave_vst3::wrapper::FactoryObj;

thread_local! {
    /// The events of the last block the plugin ran on this thread.
    static SEEN: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

struct Expressive;

impl Erased for Expressive {
    const INFO: Info = Info {
        id: "com.stave.test.expressive-vst3",
        name: "Expressive (VST3)",
        vendor: "stave tests",
        description: "note expression fixture",
        features: &[stave_core::Feature::Instrument],
        ..Info::INSTRUMENT
    };
    const LAYOUTS: &'static [Layout] = &[Layout::INSTRUMENT];
    const NOTE_EXPRESSIONS: &'static [NoteExpressionKind] =
        &[NoteExpressionKind::Pitch, NoteExpressionKind::Pressure];

    fn new(_telemetry: &Telemetry) -> Self {
        Self
    }
    fn process(&mut self, block: &mut Block<'_>) {
        SEEN.with(|s| *s.borrow_mut() = block.events().to_vec());
    }
}

impl stave_vst3::wrapper::Vst3Export for Expressive {}

stave_vst3::export_vst3!(Expressive);

#[repr(C)]
struct RawObj<V> {
    vtbl: *const V,
}

/// A host's event list.
#[repr(C)]
struct Events {
    vtbl: *const IEventListVtbl,
    events: Vec<Event3>,
}

type Event3 = stave_vst3::sys::Event;

unsafe extern "C" fn list_qi(_: *mut IEventList, _: *const Tuid, _: *mut *mut c_void) -> Tresult {
    K_NO_INTERFACE
}
unsafe extern "C" fn list_ref(_: *mut IEventList) -> u32 {
    1
}
unsafe extern "C" fn list_count(this: *mut IEventList) -> i32 {
    unsafe { (&(*(this as *mut Events)).events).len() as i32 }
}
unsafe extern "C" fn list_get(this: *mut IEventList, index: i32, event: *mut Event3) -> Tresult {
    match unsafe { (&(*(this as *mut Events)).events).get(index as usize) } {
        Some(e) => {
            unsafe { *event = *e };
            K_RESULT_OK
        }
        None => K_INVALID_ARGUMENT,
    }
}
unsafe extern "C" fn list_add(_: *mut IEventList, _: *mut Event3) -> Tresult {
    K_RESULT_FALSE
}
static LIST_VTBL: IEventListVtbl = IEventListVtbl {
    query_interface: list_qi,
    add_ref: list_ref,
    release: list_ref,
    get_event_count: list_count,
    get_event: list_get,
    add_event: list_add,
};

fn event(offset: i32, r#type: u16, data: EventData) -> Event3 {
    Event3 {
        bus_index: 0,
        sample_offset: offset,
        ppq_position: 0.0,
        flags: 0,
        r#type,
        data,
    }
}

const FRAMES: usize = 64;

unsafe fn create() -> *mut FUnknown {
    let factory = GetPluginFactory() as *mut FactoryObj;
    let fvtbl = unsafe { &*(*factory).vtbl };
    let cid = <Expressive as stave_vst3::wrapper::Vst3Export>::COMPONENT_CID;
    let mut obj: *mut c_void = ptr::null_mut();
    let res = unsafe {
        (fvtbl.create_instance)(
            factory as *mut FUnknown,
            cid.as_ptr() as FidString,
            IID_ICOMPONENT.as_ptr() as FidString,
            &mut obj,
        )
    };
    assert_eq!(res, K_RESULT_OK);
    obj as *mut FUnknown
}

unsafe fn query<V>(object: *mut FUnknown, iid: &Tuid) -> *mut FUnknown {
    let qi = unsafe { (*(*(object as *mut RawObj<IComponentVtbl>)).vtbl).query_interface };
    let mut out: *mut c_void = ptr::null_mut();
    assert_eq!(unsafe { qi(object, iid, &mut out) }, K_RESULT_OK);
    out as *mut FUnknown
}

unsafe fn vtbl<V>(object: *mut FUnknown) -> &'static V {
    unsafe { &*(*(object as *mut RawObj<V>)).vtbl }
}

#[test]
fn the_controller_declares_the_plugins_kinds_and_maps_physical_controls() {
    unsafe {
        let component = create();
        let ne =
            query::<INoteExpressionControllerVtbl>(component, &IID_INOTE_EXPRESSION_CONTROLLER);
        let v = vtbl::<INoteExpressionControllerVtbl>(ne);
        assert_eq!((v.get_note_expression_count)(ne, 0, 0), 2);
        assert_eq!((v.get_note_expression_count)(ne, 1, 0), 0, "one event bus");
        let mut info: NoteExpressionTypeInfo = std::mem::zeroed();
        assert_eq!(
            (v.get_note_expression_info)(ne, 0, 3, 0, &mut info),
            K_RESULT_OK
        );
        assert_eq!(
            (info.type_id, info.value_desc.default_value, info.flags),
            (NOTE_EXPRESSION_TUNING, 0.5, NOTE_EXPRESSION_IS_BIPOLAR)
        );
        assert_eq!(String::from_utf16_lossy(&info.title[..6]), "Tuning");
        assert_eq!(
            (v.get_note_expression_info)(ne, 0, 0, 1, &mut info),
            K_RESULT_OK
        );
        assert_eq!(
            info.type_id, NOTE_EXPRESSION_CUSTOM_START,
            "pressure is the first custom type"
        );
        assert_eq!(
            (v.get_note_expression_info)(ne, 0, 0, 2, &mut info),
            K_INVALID_ARGUMENT
        );

        let mut text = [0u16; 128];
        assert_eq!(
            (v.get_note_expression_string_by_value)(
                ne,
                0,
                0,
                NOTE_EXPRESSION_TUNING,
                0.55,
                &mut text
            ),
            K_RESULT_OK
        );
        assert_eq!(String::from_utf16_lossy(&text[..6]), "+12.00");
        let mut value = 0.0;
        assert_eq!(
            (v.get_note_expression_value_by_string)(
                ne,
                0,
                0,
                NOTE_EXPRESSION_TUNING,
                text.as_ptr(),
                &mut value
            ),
            K_RESULT_OK
        );
        assert!((value - 0.55).abs() < 1e-9);
        assert_eq!(
            (v.get_note_expression_string_by_value)(
                ne,
                0,
                0,
                NOTE_EXPRESSION_BRIGHTNESS,
                0.5,
                &mut text
            ),
            K_INVALID_ARGUMENT,
            "brightness is not declared"
        );

        let pui = query::<INoteExpressionPhysicalUiMappingVtbl>(
            component,
            &IID_INOTE_EXPRESSION_PHYSICAL_UI_MAPPING,
        );
        let mut map = [PUI_X_MOVEMENT, PUI_Y_MOVEMENT, PUI_PRESSURE].map(|p| PhysicalUiMap {
            physical_ui_type_id: p,
            note_expression_type_id: 7,
        });
        let mut list = PhysicalUiMapList {
            count: 3,
            map: map.as_mut_ptr(),
        };
        assert_eq!(
            (vtbl::<INoteExpressionPhysicalUiMappingVtbl>(pui).get_physical_ui_mapping)(
                pui, 0, 0, &mut list
            ),
            K_RESULT_OK
        );
        assert_eq!(
            map.map(|m| m.note_expression_type_id),
            [
                NOTE_EXPRESSION_TUNING,
                NOTE_EXPRESSION_INVALID,
                NOTE_EXPRESSION_CUSTOM_START
            ]
        );

        let release = vtbl::<IComponentVtbl>(component).release;
        release(pui);
        release(ne);
        release(component);
    }
}

#[test]
fn the_processor_reads_values_poly_pressure_and_tuning() {
    unsafe {
        let component = create();
        let processor = query::<IAudioProcessorVtbl>(component, &IID_IAUDIO_PROCESSOR);
        let pv = vtbl::<IAudioProcessorVtbl>(processor);
        let mut setup = ProcessSetup {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            max_samples_per_block: FRAMES as i32,
            sample_rate: 48_000.0,
        };
        assert_eq!((pv.setup_processing)(processor, &mut setup), K_RESULT_OK);
        assert_eq!(
            (vtbl::<IComponentVtbl>(component).set_active)(component, 1),
            K_RESULT_OK
        );

        let mut events = Events {
            vtbl: &LIST_VTBL,
            events: vec![
                event(
                    0,
                    EVENT_NOTE_ON,
                    EventData {
                        note_on: NoteOnEvent {
                            channel: 0,
                            pitch: 60,
                            tuning: 50.0,
                            velocity: 1.0,
                            length: 0,
                            note_id: 5,
                        },
                    },
                ),
                event(
                    2,
                    EVENT_NOTE_EXPRESSION_VALUE,
                    EventData {
                        note_expression_value: NoteExpressionValueEvent {
                            type_id: NOTE_EXPRESSION_TUNING,
                            note_id: 5,
                            value: 0.55,
                        },
                    },
                ),
                event(
                    3,
                    EVENT_POLY_PRESSURE,
                    EventData {
                        poly_pressure: PolyPressureEvent {
                            channel: 0,
                            pitch: 60,
                            pressure: 0.75,
                            note_id: 5,
                        },
                    },
                ),
                event(
                    4,
                    EVENT_NOTE_EXPRESSION_VALUE,
                    EventData {
                        note_expression_value: NoteExpressionValueEvent {
                            type_id: NOTE_EXPRESSION_BRIGHTNESS,
                            note_id: 5,
                            value: 1.0,
                        },
                    },
                ),
            ],
        };
        let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
        let mut outs = [l.as_mut_ptr(), r.as_mut_ptr()];
        let mut out_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers_32: outs.as_mut_ptr(),
        };
        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: FRAMES as i32,
            num_inputs: 0,
            num_outputs: 1,
            inputs: ptr::null_mut(),
            outputs: &mut out_bus,
            input_parameter_changes: ptr::null_mut(),
            output_parameter_changes: ptr::null_mut(),
            input_events: &mut events as *mut Events as *mut IEventList,
            output_events: ptr::null_mut(),
            process_context: ptr::null_mut(),
        };
        assert_eq!((pv.process)(processor, &mut data), K_RESULT_OK);

        let seen = SEEN.with(|s| s.borrow().clone());
        let on = seen[0].as_note().unwrap();
        assert_eq!((on.note_id, on.tuning), (5, 0.5), "50 cents");
        let x: Vec<_> = seen[1..]
            .iter()
            .map(|e| match e.kind {
                EventKind::NoteExpression(x) => (e.frame, x.note.note_id, x.kind, x.value),
                k => panic!("{k:?}"),
            })
            .collect();
        assert_eq!(x.len(), 2, "brightness, undeclared, is left out: {x:?}");
        assert_eq!((x[0].0, x[0].1, x[0].2), (2, 5, NoteExpressionKind::Pitch));
        assert!((x[0].3 - 12.0).abs() < 1e-4);
        assert_eq!(x[1], (3, 5, NoteExpressionKind::Pressure, 0.75));

        let release = vtbl::<IComponentVtbl>(component).release;
        (vtbl::<IComponentVtbl>(component).set_active)(component, 0);
        release(processor);
        release(component);
    }
}
