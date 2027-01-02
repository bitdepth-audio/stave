//! The real-time API end to end: every format opened, split into a
//! processor and a controller, and driven with a parameter change at a
//! sample offset. The change must land on its frame (VST3, CLAP, AU) or
//! on its sub-block boundary (stages): output before it is bit-identical
//! to a run without it, output from it on is not.
//!
//! Only Tilt is linked here: every stave plugin exports the same
//! `#[no_mangle]` entry symbols, so one test binary hosts one plugin
//! (the instrument's tests are in `realtime_instrument.rs`).

use std::num::NonZeroUsize;
use std::path::Path;

use stave_core::Event;
use stave_host::clap::ClapInstance;
use stave_host::config::{HostConfig, SampleRate};
use stave_host::opened::Opened;
use stave_host::plugin::LoadedPlugin;
use stave_host::realtime::{Block, Controller, InlinePool, ParamChange, Processor};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 128;

fn config() -> HostConfig {
    HostConfig {
        sample_rate: SampleRate::new(RATE).unwrap(),
        max_block: NonZeroUsize::new(BLOCK).unwrap(),
        ..HostConfig::default()
    }
}

fn tilt_vst3() -> (Box<dyn Processor>, Controller) {
    let (p, c) =
        LoadedPlugin::from_entry_points(stave_host::entry_points!(stave_tilt_vst3), config())
            .expect("tilt loads")
            .split();
    (Box::new(p), c)
}

fn tilt_clap() -> (Box<dyn Processor>, Controller) {
    // SAFETY: tilt's `clap_entry` is a `clap_plugin_entry` (stave-clap
    // asserts its layout against the C header).
    let entry = unsafe {
        &*(std::ptr::addr_of!(stave_tilt_vst3::clap_entry)
            as *const clap_sys::entry::clap_plugin_entry)
    };
    let (p, c) = ClapInstance::from_entry(entry, config())
        .expect("tilt opens as CLAP")
        .split();
    (Box::new(p), c)
}

fn opened(path: &str) -> (Box<dyn Processor>, Controller) {
    Opened::open(Path::new(path), config())
        .expect("opens")
        .split()
}

/// Two blocks of a tone; `changes` and `notes` ride the second block.
/// Returns channel 0 of the second block.
fn second_block(p: &mut dyn Processor, changes: &[ParamChange], notes: &[Event]) -> Vec<f32> {
    let l = p.layout();
    let tone: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.07).sin() * 0.25).collect();
    let ins: Vec<&[f32]> = (0..l.inputs).map(|_| &tone[..]).collect();
    let mut out = vec![vec![0.0f32; BLOCK]; l.outputs];
    let pool = InlinePool;
    for block in 0..2 {
        let (c, n) = if block == 1 {
            (changes, notes)
        } else {
            (&[][..], &[][..])
        };
        let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
        p.process(&ins, &mut outs, &Block::new(n, c).with_pool(&pool));
    }
    out.swap_remove(0)
}

/// The first frame where `a` and `b` differ.
fn first_difference(a: &[f32], b: &[f32]) -> Option<usize> {
    a.iter().zip(b).position(|(x, y)| x != y)
}

/// Output param (−24..24 dB) to its minimum at `frame` of block two.
fn assert_lands_at(
    make: impl Fn() -> (Box<dyn Processor>, Controller),
    name: &str,
    plain: f64,
    frame: u32,
    lands: usize,
) {
    let (mut plain_run, _) = make();
    let (mut changed_run, mut ctrl) = make();
    let index = ctrl.param_index(name).unwrap_or_else(|| {
        panic!(
            "no {name} in {:?}",
            ctrl.params().iter().map(|p| &p.name).collect::<Vec<_>>()
        )
    });
    let change = ctrl.change(frame, index, plain).expect("writable");
    let a = second_block(plain_run.as_mut(), &[], &[]);
    let b = second_block(changed_run.as_mut(), &[change], &[]);
    let first = first_difference(&a, &b).expect("the change moved the output");
    assert_eq!(
        first,
        lands,
        "{}: the change at frame {frame} first shows at {first}",
        ctrl.name()
    );
}

#[test]
fn vst3_param_changes_land_on_their_sample_offset() {
    assert_lands_at(tilt_vst3, "Output", -24.0, 77, 77);
}

#[test]
fn clap_param_changes_land_on_their_sample_offset() {
    assert_lands_at(tilt_clap, "Output", -24.0, 77, 77);
}

#[test]
fn stage_param_changes_land_on_the_sub_block_at_or_before_them() {
    let make = || opened("stage:filter/peak");
    assert_lands_at(make, "db", -24.0, 77, 64);
}

#[cfg(target_os = "macos")]
#[test]
fn audio_unit_param_changes_land_on_their_sample_offset() {
    // Apple's AUDelay (AUBase): a scheduled wet/dry change slices the block.
    let make = || opened("au:Apple:AUDelay");
    let (_, ctrl) = make();
    let name = ctrl
        .params()
        .iter()
        .find(|p| p.name.to_lowercase().contains("dry/wet"))
        .map(|p| p.name.clone());
    let Some(name) = name else {
        panic!("AUDelay lists no dry/wet")
    };
    assert_lands_at(make, &name, 0.0, 77, 77);
}

#[test]
fn controllers_index_read_and_round_trip_state() {
    for (mut p, mut c) in [tilt_vst3(), tilt_clap(), opened("stage:filter/peak")] {
        let label = c.name().to_string();
        assert!(!c.params().is_empty(), "{label}");
        let i = c.params().iter().position(|p| !p.read_only).unwrap() as u32;
        let info = c.param(i).unwrap().clone();
        assert_eq!(c.param_index(&info.name), Some(i), "{label}");
        let saved = c.save_state().unwrap_or_else(|e| panic!("{label}: {e}"));
        let n = c.to_normalized(i, info.max).unwrap();
        let change = ParamChange::new(0, i, n);
        second_block(p.as_mut(), &[change], &[]);
        c.sync(i, n);
        let moved = c.value(i).unwrap();
        assert!(
            (moved - info.max).abs() < 1e-6 * (1.0 + info.max.abs()),
            "{label}: {} → {moved}",
            info.max
        );
        c.load_state(&saved)
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        let back = c.value(i).unwrap();
        assert!(
            (back - info.default).abs() < 1e-6 * (1.0 + info.default.abs()),
            "{label}: restored {back}, default {}",
            info.default
        );
        let notices = c.poll();
        assert!(!notices.restart_requested, "{label}");
        assert_eq!(p.latency(), 0, "{label}");
    }
}

#[test]
fn opened_clap_runs_as_an_offline_instance() {
    use stave_host::instance::Instance;
    // SAFETY: as `tilt_clap`.
    let entry = unsafe {
        &*(std::ptr::addr_of!(stave_tilt_vst3::clap_entry)
            as *const clap_sys::entry::clap_plugin_entry)
    };
    let mut inst = ClapInstance::from_entry(entry, config()).expect("tilt opens");
    assert_eq!(inst.info().name, "Stave Tilt");
    let l = inst.layout();
    assert_eq!((l.inputs, l.outputs), (2, 2));
    inst.set_param("Output", -12.0).unwrap();
    let out = inst
        .params()
        .into_iter()
        .find(|p| p.name == "Output")
        .unwrap();
    assert!(
        (out.value + 12.0).abs() < 1e-9,
        "a set reads back at once: {}",
        out.value
    );
    assert!(inst.set_param("Output", 99.0).is_err());
    // Any length, past max_block, ragged ends silenced.
    let x = vec![0.25f32; 3 * BLOCK + 5];
    let (mut a, mut b) = (vec![1.0f32; x.len() + 3], vec![1.0f32; x.len() + 3]);
    inst.process(&[&x, &x], &mut [&mut a[..x.len()], &mut b[..x.len()]], &[]);
    assert!(a[..x.len()].iter().any(|v| *v != 0.0));
}

#[test]
fn a_stage_reset_clears_its_ring() {
    let (mut p, _c) = opened("stage:reverb/plate_emt140");
    let l = p.layout();
    let tone: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.07).sin() * 0.25).collect();
    let silence = vec![0.0f32; BLOCK];
    let mut out = vec![vec![0.0f32; BLOCK]; l.outputs];
    let pool = InlinePool;
    let mut block = |p: &mut dyn Processor, input: &[f32]| {
        let ins: Vec<&[f32]> = (0..l.inputs).map(|_| input).collect();
        let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
        p.process(&ins, &mut outs, &Block::new(&[], &[]).with_pool(&pool));
        out.iter().flatten().any(|v| *v != 0.0)
    };
    for _ in 0..8 {
        block(p.as_mut(), &tone);
    }
    assert!(block(p.as_mut(), &silence), "the plate rings on");
    p.reset();
    assert!(!block(p.as_mut(), &silence), "silent after the reset");
}
