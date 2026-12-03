//! Aux outputs through the real VST3 vtable path: a drum-rack-shaped
//! instrument declaring two stereo pad outs beside its main output (and
//! a main-only fallback). The buses follow the main output as aux buses,
//! off by default; `setBusArrangements` matches the whole output
//! proposal; and in `process` each bus carries only what the plugin
//! wrote to it, while a host that passes the main bus alone (the pads
//! left inactive, as stave-host does) still gets its main output.

// Every `unsafe` block here plays the host: it calls the plugin's COM
// ABI with pointers this file owns, under the VST3 SDK's contract. Miri
// runs it.
#![allow(clippy::undocumented_unsafe_blocks)]

use std::ffi::c_void;
use std::ptr;

use stave_core::runtime::Erased;
use stave_core::{Aux, Block, Channels, Info, Layout, Telemetry};
use stave_vst3::sys::*;
use stave_vst3::wrapper::FactoryObj;

struct Pads;

impl Erased for Pads {
    const INFO: Info = Info {
        id: "com.stave.test.aux-out",
        name: "Aux Out",
        vendor: "stave tests",
        version: "0.0.0",
        url: "",
        description: "aux output fixture",
        features: &[],
        au: None,
    };

    const LAYOUTS: &'static [Layout] = &[
        Layout {
            aux_out: &[
                Aux {
                    name: "Kick",
                    channels: Channels::Stereo,
                },
                Aux {
                    name: "Snare",
                    channels: Channels::Stereo,
                },
            ],
            ..Layout::INSTRUMENT
        },
        Layout::INSTRUMENT,
    ];

    fn new(_telemetry: &Telemetry) -> Self {
        Self
    }

    /// Main 0.25 on both channels, the kick pad 0.5 / −0.5; the snare
    /// pad is never written.
    fn process(&mut self, block: &mut Block<'_>) {
        block.lanes::<2>().run(|frame| {
            frame.write(0, 0.25);
            frame.write(1, 0.25);
            frame.write_aux(0, 0, 0.5);
            frame.write_aux(0, 1, -0.5);
        });
    }
}

impl stave_vst3::wrapper::Vst3Export for Pads {}

stave_vst3::export_vst3!(Pads);

#[repr(C)]
struct RawObj<V> {
    vtbl: *const V,
}

const FRAMES: usize = 64;

struct Host {
    component: *mut FUnknown,
    processor: *mut FUnknown,
}

impl Host {
    unsafe fn new() -> Self {
        let factory = GetPluginFactory() as *mut FactoryObj;
        let fvtbl = unsafe { &*(*factory).vtbl };
        let cid = <Pads as stave_vst3::wrapper::Vst3Export>::COMPONENT_CID;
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
        let component = obj as *mut FUnknown;
        let qi = unsafe { (*(*(component as *mut RawObj<IComponentVtbl>)).vtbl).query_interface };
        let mut proc_obj: *mut c_void = ptr::null_mut();
        assert_eq!(
            unsafe { qi(component, &IID_IAUDIO_PROCESSOR, &mut proc_obj) },
            K_RESULT_OK
        );
        Host {
            component,
            processor: proc_obj as *mut FUnknown,
        }
    }

    unsafe fn comp(&self) -> &'static IComponentVtbl {
        unsafe { &*(*(self.component as *mut RawObj<IComponentVtbl>)).vtbl }
    }

    unsafe fn proc(&self) -> &'static IAudioProcessorVtbl {
        unsafe { &*(*(self.processor as *mut RawObj<IAudioProcessorVtbl>)).vtbl }
    }

    unsafe fn outputs(&self) -> i32 {
        unsafe { (self.comp().get_bus_count)(self.component, MEDIA_TYPE_AUDIO, BUS_DIR_OUTPUT) }
    }

    unsafe fn arrange(&self, outs: &mut [SpeakerArrangement]) -> Tresult {
        unsafe {
            (self.proc().set_bus_arrangements)(
                self.processor,
                ptr::null_mut(),
                0,
                outs.as_mut_ptr(),
                outs.len() as i32,
            )
        }
    }

    unsafe fn activate(&self) {
        let mut setup = ProcessSetup {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            max_samples_per_block: FRAMES as i32,
            sample_rate: 48_000.0,
        };
        unsafe {
            assert_eq!(
                (self.proc().setup_processing)(self.processor, &mut setup),
                K_RESULT_OK
            );
            assert_eq!((self.comp().set_active)(self.component, 1), K_RESULT_OK);
        }
    }

    /// One block over `buses` (each a list of channels, prefilled with
    /// stale samples a host might leave there).
    unsafe fn process(&self, buses: &mut [Vec<Vec<f32>>]) {
        let mut ptrs: Vec<Vec<*mut f32>> = buses
            .iter_mut()
            .map(|bus| bus.iter_mut().map(|c| c.as_mut_ptr()).collect())
            .collect();
        let mut outs: Vec<AudioBusBuffers> = ptrs
            .iter_mut()
            .map(|p| AudioBusBuffers {
                num_channels: p.len() as i32,
                silence_flags: 0,
                channel_buffers_32: p.as_mut_ptr(),
            })
            .collect();
        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: FRAMES as i32,
            num_inputs: 0,
            num_outputs: outs.len() as i32,
            inputs: ptr::null_mut(),
            outputs: outs.as_mut_ptr(),
            input_parameter_changes: ptr::null_mut(),
            output_parameter_changes: ptr::null_mut(),
            input_events: ptr::null_mut(),
            output_events: ptr::null_mut(),
            process_context: ptr::null_mut(),
        };
        assert_eq!(
            unsafe { (self.proc().process)(self.processor, &mut data) },
            K_RESULT_OK
        );
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            let release = self.comp().release;
            release(self.processor);
            release(self.component);
        }
    }
}

fn utf16(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn stale_bus() -> Vec<Vec<f32>> {
    vec![vec![9.0; FRAMES]; 2]
}

fn holds(bus: &[Vec<f32>], left: f32, right: f32) -> bool {
    bus[0].iter().all(|&y| y == left) && bus[1].iter().all(|&y| y == right)
}

#[test]
fn aux_outputs_are_aux_buses_after_the_main_output() {
    let host = unsafe { Host::new() };
    assert_eq!(unsafe { host.outputs() }, 3, "main + two pads");
    let mut info: BusInfo = unsafe { std::mem::zeroed() };
    let get = |index: i32, info: &mut BusInfo| unsafe {
        (host.comp().get_bus_info)(
            host.component,
            MEDIA_TYPE_AUDIO,
            BUS_DIR_OUTPUT,
            index,
            info,
        )
    };
    assert_eq!(get(0, &mut info), K_RESULT_OK);
    assert_eq!(info.bus_type, BUS_TYPE_MAIN);
    assert_eq!(info.flags, BUS_FLAG_DEFAULT_ACTIVE);
    assert_eq!(get(2, &mut info), K_RESULT_OK);
    assert_eq!(info.bus_type, BUS_TYPE_AUX);
    assert_eq!(info.flags, 0, "a pad out is off until the host routes it");
    assert_eq!(info.channel_count, 2);
    assert_eq!(utf16(&info.name), "Snare");
    assert_ne!(get(3, &mut info), K_RESULT_OK, "nothing past the pads");

    let mut arr: SpeakerArrangement = 0;
    assert_eq!(
        unsafe { (host.proc().get_bus_arrangement)(host.processor, BUS_DIR_OUTPUT, 1, &mut arr) },
        K_RESULT_OK
    );
    assert_eq!(arr, K_STEREO);
}

#[test]
fn set_bus_arrangements_matches_the_whole_output_proposal() {
    let host = unsafe { Host::new() };
    assert_eq!(unsafe { host.arrange(&mut [K_STEREO]) }, K_RESULT_OK);
    assert_eq!(unsafe { host.outputs() }, 1, "the main-only member");
    assert_eq!(
        unsafe { host.arrange(&mut [K_STEREO, K_STEREO, K_STEREO]) },
        K_RESULT_OK
    );
    assert_eq!(unsafe { host.outputs() }, 3, "the pads member");
    assert_eq!(
        unsafe { host.arrange(&mut [K_STEREO, K_STEREO]) },
        K_RESULT_FALSE,
        "one pad is no declared member"
    );
    assert_eq!(
        unsafe { host.arrange(&mut [K_STEREO, K_MONO, K_STEREO]) },
        K_RESULT_FALSE,
        "a mono pad is no declared member"
    );
    assert_eq!(unsafe { host.outputs() }, 3, "a refusal changes nothing");
}

#[test]
fn each_bus_carries_only_its_own_signal() {
    let host = unsafe { Host::new() };
    unsafe { host.activate() };

    let mut buses = vec![stale_bus(), stale_bus(), stale_bus()];
    unsafe { host.process(&mut buses) };
    assert!(holds(&buses[0], 0.25, 0.25), "main");
    assert!(holds(&buses[1], 0.5, -0.5), "the kick pad");
    assert!(
        holds(&buses[2], 0.0, 0.0),
        "the unwritten snare pad is silence"
    );

    // The pads inactive: a host passing the main bus alone.
    let mut main_only = vec![stale_bus()];
    unsafe { host.process(&mut main_only) };
    assert!(holds(&main_only[0], 0.25, 0.25));

    // A pad bus passed without channels (inactive, no buffers).
    let mut no_kick = vec![stale_bus(), Vec::new(), stale_bus()];
    unsafe { host.process(&mut no_kick) };
    assert!(holds(&no_kick[0], 0.25, 0.25));
    assert!(holds(&no_kick[2], 0.0, 0.0));
}
