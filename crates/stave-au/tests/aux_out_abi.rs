//! Aux outputs through AudioToolbox's own dispatch: a drum-rack-shaped
//! instrument with two stereo pad outs, registered in this process
//! (`AudioComponentRegister`) and pulled as a DAW pulls a multi-output
//! unit — every output element in turn for one time stamp. The plugin
//! runs once per time stamp, whichever element is pulled first, and each
//! element carries only its own bus.

#![cfg(target_os = "macos")]
// Every `unsafe` block here plays the host: AudioToolbox calls with
// pointers this file owns.
#![allow(clippy::undocumented_unsafe_blocks)]

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use stave_au::sys::*;
use stave_core::runtime::Erased;
use stave_core::{Aux, Block, Channels, Info, Layout, Telemetry};

/// Blocks the plugin ran.
static RAN: AtomicUsize = AtomicUsize::new(0);

struct Pads;

impl Erased for Pads {
    const INFO: Info = Info {
        id: "com.stave.test.au-aux-out",
        name: "Aux Out",
        vendor: "stave tests",
        version: "0.0.0",
        ..Info::INSTRUMENT
    };
    const LAYOUTS: &'static [Layout] = &[Layout {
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
    }];

    fn new(_telemetry: &Telemetry) -> Self {
        Self
    }

    /// Main 0.25, the kick pad 0.5 / −0.5; the snare pad never written.
    fn process(&mut self, block: &mut Block<'_>) {
        RAN.fetch_add(1, Ordering::Relaxed);
        block.lanes::<2>().run(|frame| {
            frame.write(0, 0.25);
            frame.write(1, 0.25);
            frame.write_aux(0, 0, 0.5);
            frame.write_aux(0, 1, -0.5);
        });
    }
}

impl stave_au::AuExport for Pads {}

stave_au::export_au!(Pads);

const FRAMES: usize = 64;

fn open() -> AudioUnit {
    let desc = AudioComponentDescription {
        componentType: fourcc(b"aumu"),
        componentSubType: fourcc(b"auxo"),
        componentManufacturer: fourcc(b"StTs"),
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    let mut unit: AudioUnit = ptr::null_mut();
    unsafe {
        let name = "stave tests: Aux Out";
        let name = CFStringCreateWithBytes(
            ptr::null(),
            name.as_ptr(),
            name.len() as CFIndex,
            kCFStringEncodingUTF8,
            0,
        );
        let component = AudioComponentRegister(&desc, name, 0, StaveAUFactory);
        assert!(!component.is_null(), "registered");
        assert_eq!(AudioComponentInstanceNew(component, &mut unit), noErr);
        let frames = FRAMES as u32;
        assert_eq!(
            AudioUnitSetProperty(
                unit,
                kAudioUnitProperty_MaximumFramesPerSlice,
                kAudioUnitScope_Global,
                0,
                (&frames as *const u32).cast(),
                4,
            ),
            noErr
        );
        assert_eq!(AudioUnitInitialize(unit), noErr);
    }
    unit
}

/// A stereo buffer list over `l` and `r`.
#[repr(C)]
struct Stereo {
    count: u32,
    buffers: [AuBuffer; 2],
}

/// Pull output element `bus` at `sample_time`; its two channels.
fn pull(unit: AudioUnit, bus: u32, sample_time: f64) -> [Vec<f32>; 2] {
    let (mut l, mut r) = (vec![9.0f32; FRAMES], vec![9.0f32; FRAMES]);
    let buffer = |data: &mut Vec<f32>| AuBuffer {
        mNumberChannels: 1,
        mDataByteSize: (FRAMES * 4) as u32,
        mData: data.as_mut_ptr().cast::<c_void>(),
    };
    let mut list = Stereo {
        count: 2,
        buffers: [buffer(&mut l), buffer(&mut r)],
    };
    let time = AudioTimeStamp {
        mSampleTime: sample_time,
        mFlags: kAudioTimeStampSampleTimeValid,
        ..AudioTimeStamp::default()
    };
    let mut flags = 0u32;
    let status = unsafe {
        AudioUnitRender(
            unit,
            &mut flags,
            &time,
            bus,
            FRAMES as u32,
            (&mut list as *mut Stereo).cast(),
        )
    };
    assert_eq!(status, noErr, "element {bus}");
    [l, r]
}

fn holds(out: &[Vec<f32>; 2], left: f32, right: f32) -> bool {
    out[0].iter().all(|&y| y == left) && out[1].iter().all(|&y| y == right)
}

#[test]
fn each_output_element_carries_its_own_bus_from_one_block() {
    let unit = open();
    let mut count = 0u32;
    let mut size = 4u32;
    let status = unsafe {
        AudioUnitGetProperty(
            unit,
            kAudioUnitProperty_ElementCount,
            kAudioUnitScope_Output,
            0,
            (&mut count as *mut u32).cast(),
            &mut size,
        )
    };
    assert_eq!((status, count), (noErr, 3), "main + two pads");

    let before = RAN.load(Ordering::Relaxed);
    assert!(holds(&pull(unit, 0, 0.0), 0.25, 0.25), "main");
    assert!(holds(&pull(unit, 1, 0.0), 0.5, -0.5), "the kick pad");
    assert!(holds(&pull(unit, 2, 0.0), 0.0, 0.0), "the unwritten snare");
    assert_eq!(
        RAN.load(Ordering::Relaxed) - before,
        1,
        "one block per time stamp"
    );

    // A host pulling a pad before the main output at the next stamp.
    assert!(holds(&pull(unit, 2, FRAMES as f64), 0.0, 0.0));
    assert!(holds(&pull(unit, 0, FRAMES as f64), 0.25, 0.25));
    assert!(holds(&pull(unit, 1, FRAMES as f64), 0.5, -0.5));
    assert_eq!(RAN.load(Ordering::Relaxed) - before, 2);

    unsafe {
        AudioUnitUninitialize(unit);
        AudioComponentInstanceDispose(unit);
    }
}
