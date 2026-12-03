//! Idle costs nothing, through the real VST3 vtable path: an effect
//! whose input is silent and whose output has died away is not run
//! (`stave_core::runtime::Rest`), nor is one switched off by the host's
//! bypass once its crossfade is done — and neither changes a sample of
//! what the host hears. A host keeps calling `process` on every
//! instance between clips; twenty idle instances must not cost twenty
//! playing ones.

// Every `unsafe` block here plays the host: it calls the plugin's COM
// ABI with pointers this file owns, under the VST3 SDK's contract.
#![allow(clippy::undocumented_unsafe_blocks)]

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

use stave_core::params::{AnyParam, BoolParam, FloatParam, Params, Range, Smooth};
use stave_core::runtime::Erased;
use stave_core::{Block, Info, ParamId, Telemetry};
use stave_vst3::sys::*;
use stave_vst3::wrapper::FactoryObj;

thread_local! {
    /// Blocks the plugin ran on this thread (each test is one thread).
    static RAN: Cell<usize> = const { Cell::new(0) };
    /// The live instance's params, for the test to flip the bypass.
    static PARAMS: std::cell::RefCell<Option<Arc<EchoParams>>> = const { std::cell::RefCell::new(None) };
}

#[derive(stave_core::Params)]
struct EchoParams {
    gain: FloatParam,
    bypass: BoolParam,
}

const TAPS: usize = 16;

/// y[n] = gain·x[n] + 0.25·x[n − 16]: linear, stateful, Tail::None (its
/// 16-sample echo is inside the hold), counting its blocks.
struct Echo {
    params: Arc<EchoParams>,
    dly: [[f32; TAPS]; 2],
    pos: usize,
}

impl Erased for Echo {
    const INFO: Info = Info {
        id: "com.stave.test.rest",
        name: "Test Rest",
        vendor: "stave tests",
        version: "0.0.0",
        url: "",
        description: "rest fixture",
        features: &[],
        au: None,
    };

    fn new(_telemetry: &Telemetry) -> Self {
        let params = Arc::new(EchoParams {
            gain: FloatParam::new(ParamId(0), "gain", Range::linear(0.0, 1.0))
                .default(0.5)
                .smooth(Smooth::Off),
            bypass: BoolParam::bypass(ParamId(1), "Bypass"),
        });
        PARAMS.with(|p| *p.borrow_mut() = Some(params.clone()));
        Self {
            params,
            dly: [[0.0; TAPS]; 2],
            pos: 0,
        }
    }

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn process(&mut self, block: &mut Block<'_>) {
        RAN.with(|r| r.set(r.get() + 1));
        let gain = self.params.gain.value();
        let chans = block
            .output()
            .channel_count()
            .min(2)
            .min(block.input().channel_count());
        for f in 0..block.frames() {
            for c in 0..chans {
                let x = block.input().channel(c)[f];
                let d = self.dly[c][self.pos];
                self.dly[c][self.pos] = x;
                block.output().channel_mut(c)[f] = gain * x + 0.25 * d;
            }
            self.pos = (self.pos + 1) % TAPS;
        }
    }
}

impl stave_vst3::wrapper::Vst3Export for Echo {}

stave_vst3::export_vst3!(Echo);

#[repr(C)]
struct RawObj<V> {
    vtbl: *const V,
}

struct Host {
    component: *mut FUnknown,
    processor: *mut FUnknown,
}

const RATE: f64 = 48_000.0;
const FRAMES: usize = 480;

impl Host {
    unsafe fn new() -> Self {
        let factory = GetPluginFactory() as *mut FactoryObj;
        let fvtbl = unsafe { &*(*factory).vtbl };
        let cid = <Echo as stave_vst3::wrapper::Vst3Export>::COMPONENT_CID;
        let mut obj: *mut c_void = ptr::null_mut();
        let res = unsafe {
            (fvtbl.create_instance)(
                factory as *mut FUnknown,
                cid.as_ptr() as FidString,
                IID_ICOMPONENT.as_ptr() as FidString,
                &mut obj,
            )
        };
        assert_eq!(res, K_RESULT_OK, "createInstance failed");
        let component = obj as *mut FUnknown;
        let qi = unsafe { (*(*(component as *mut RawObj<IComponentVtbl>)).vtbl).query_interface };
        let mut proc_obj: *mut c_void = ptr::null_mut();
        assert_eq!(
            unsafe { qi(component, &IID_IAUDIO_PROCESSOR, &mut proc_obj) },
            K_RESULT_OK
        );
        let host = Host {
            component,
            processor: proc_obj as *mut FUnknown,
        };
        let mut setup = ProcessSetup {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            max_samples_per_block: FRAMES as i32,
            sample_rate: RATE,
        };
        unsafe {
            assert_eq!(
                (host.proc_vtbl().setup_processing)(host.processor, &mut setup),
                K_RESULT_OK
            );
            assert_eq!(
                (host.comp_vtbl().set_active)(host.component, 1),
                K_RESULT_OK
            );
        }
        host
    }

    unsafe fn comp_vtbl(&self) -> &'static IComponentVtbl {
        unsafe { &*(*(self.component as *mut RawObj<IComponentVtbl>)).vtbl }
    }
    unsafe fn proc_vtbl(&self) -> &'static IAudioProcessorVtbl {
        unsafe { &*(*(self.processor as *mut RawObj<IAudioProcessorVtbl>)).vtbl }
    }

    /// One stereo block of `input` (both channels); the output and its
    /// silence flags.
    unsafe fn block(&self, input: &[f32]) -> (Vec<f32>, u64) {
        let (mut l, mut r) = (input.to_vec(), input.to_vec());
        let (mut ol, mut or) = (vec![1.0f32; FRAMES], vec![1.0f32; FRAMES]);
        let mut ins = [l.as_mut_ptr(), r.as_mut_ptr()];
        let mut outs = [ol.as_mut_ptr(), or.as_mut_ptr()];
        let mut in_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers_32: ins.as_mut_ptr(),
        };
        let mut out_bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers_32: outs.as_mut_ptr(),
        };
        let mut data = ProcessData {
            process_mode: 0,
            symbolic_sample_size: SAMPLE_SIZE_32,
            num_samples: FRAMES as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &mut in_bus,
            outputs: &mut out_bus,
            input_parameter_changes: ptr::null_mut(),
            output_parameter_changes: ptr::null_mut(),
            input_events: ptr::null_mut(),
            output_events: ptr::null_mut(),
            process_context: ptr::null_mut(),
        };
        assert_eq!(
            unsafe { (self.proc_vtbl().process)(self.processor, &mut data) },
            K_RESULT_OK
        );
        assert_eq!(ol, or, "both channels alike");
        (ol, out_bus.silence_flags)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            let release = self.comp_vtbl().release;
            release(self.processor);
            release(self.component);
        }
    }
}

fn ran() -> usize {
    RAN.with(Cell::get)
}

fn tone(block: usize) -> Vec<f32> {
    (0..FRAMES)
        .map(|i| (((block * FRAMES + i) as f32) * 0.05).sin() * 0.5)
        .collect()
}

/// The echo, always run: what the host must hear either way.
struct Reference {
    dly: [f32; TAPS],
    pos: usize,
}

impl Reference {
    fn block(&mut self, input: &[f32]) -> Vec<f32> {
        input
            .iter()
            .map(|&x| {
                let d = self.dly[self.pos];
                self.dly[self.pos] = x;
                self.pos = (self.pos + 1) % TAPS;
                0.5 * x + 0.25 * d
            })
            .collect()
    }
}

#[test]
fn a_silent_effect_rests_and_wakes_on_the_first_sound_bit_for_bit() {
    if cfg!(miri) {
        return; // seconds of audio: native only
    }
    let host = unsafe { Host::new() };
    let mut reference = Reference {
        dly: [0.0; TAPS],
        pos: 0,
    };
    let silence = vec![0.0f32; FRAMES];
    let hold_blocks = (stave_core::runtime::rest::HOLD_SECONDS as f64 * RATE) as usize / FRAMES;
    // Playing: every block runs.
    for b in 0..10 {
        let (out, _) = unsafe { host.block(&tone(b)) };
        assert_eq!(out, reference.block(&tone(b)));
    }
    assert_eq!(ran(), 10);
    // Silence: it runs through the hold, then rests.
    let mut flagged = 0;
    for _ in 0..(hold_blocks + 100) {
        let (out, flags) = unsafe { host.block(&silence) };
        assert_eq!(
            out,
            reference.block(&silence),
            "resting changes nothing heard"
        );
        flagged += usize::from(flags == 0b11);
    }
    let rested_at = ran();
    assert!(
        rested_at <= 10 + hold_blocks + 2,
        "ran {} silent blocks, the hold is {hold_blocks}",
        rested_at - 10
    );
    assert!(
        flagged >= 99,
        "resting blocks are flagged silent ({flagged})"
    );
    // The first sound wakes it, on that very block.
    for b in 0..5 {
        let (out, flags) = unsafe { host.block(&tone(b)) };
        assert_eq!(
            out,
            reference.block(&tone(b)),
            "woken output is the always-run output"
        );
        assert_eq!(flags, 0, "a block with sound is not flagged silent");
    }
    assert_eq!(ran(), rested_at + 5);
}

#[test]
fn a_bypassed_effect_is_not_run_once_its_crossfade_is_done() {
    if cfg!(miri) {
        return;
    }
    let host = unsafe { Host::new() };
    for b in 0..4 {
        unsafe { host.block(&tone(b)) };
    }
    PARAMS.with(|p| p.borrow().as_ref().unwrap().bypass.set_normalized(1.0));
    // The 10 ms crossfade (480 frames) runs the plugin; then the dry
    // signal alone, without it.
    for b in 4..8 {
        unsafe { host.block(&tone(b)) };
    }
    let settled = ran();
    for b in 8..40 {
        let (out, flags) = unsafe { host.block(&tone(b)) };
        assert_eq!(out, tone(b), "bypassed: the dry signal (no latency)");
        assert_eq!(flags, 0, "dry signal is not silence");
    }
    assert_eq!(ran(), settled, "a settled bypass never runs the plugin");
    assert!(settled <= 6, "the crossfade ran {} blocks", settled - 4);
    PARAMS.with(|p| p.borrow().as_ref().unwrap().bypass.set_normalized(0.0));
    unsafe { host.block(&tone(40)) };
    assert_eq!(ran(), settled + 1, "switched back on, it runs");
}
