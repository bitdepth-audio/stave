//! A split processor never allocates in `process`, parameter changes,
//! expression (CC, pitch bend, pressure) and a lent pool included: VST3 and CLAP (Tilt, linked in-process) and a
//! catalog stage. (Audio Units are left out: AudioToolbox allocates
//! inside its own `AudioUnitRender` path, which no host controls.)

// assert_no_alloc compiles its guard out of release builds.
#![cfg(debug_assertions)]

use std::num::NonZeroUsize;
use std::path::Path;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use stave_host::clap::ClapInstance;
use stave_host::config::HostConfig;
use stave_host::opened::Opened;
use stave_host::plugin::LoadedPlugin;
use stave_host::realtime::{
    Block, Controller, Expression, ExpressionKind, InlinePool, ParamChange, Processor,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const BLOCK: usize = 64;

fn config() -> HostConfig {
    HostConfig {
        max_block: NonZeroUsize::new(BLOCK).unwrap(),
        ..HostConfig::default()
    }
}

fn exercise(label: &str, (mut p, c): (Box<dyn Processor>, Controller)) {
    let changes: Vec<ParamChange> = (0..c.params().len() as u32)
        .filter(|&i| !c.param(i).unwrap().read_only)
        .flat_map(|i| [ParamChange::new(3, i, 0.9), ParamChange::new(40, i, 0.1)])
        .collect();
    let mut changes = changes;
    changes.sort_by_key(|c| c.frame);
    let x = vec![0.25f32; BLOCK];
    let ins: Vec<&[f32]> = (0..p.layout().inputs).map(|_| &x[..]).collect();
    let mut out = vec![vec![0.0f32; BLOCK]; p.layout().outputs];
    let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
    let pool = InlinePool;
    let expression = [
        Expression::new(2, 0, ExpressionKind::Cc { cc: 64, value: 1.0 }),
        Expression::new(10, 0, ExpressionKind::PitchBend(0.5)),
        Expression::new(20, 0, ExpressionKind::Pressure(0.3)),
        Expression::new(50, 0, ExpressionKind::Cc { cc: 1, value: 0.7 }),
    ];
    let cx = || {
        Block::new(&[], &changes)
            .with_expression(&expression)
            .with_pool(&pool)
    };
    // A first block outside the guard: plugins may set up lazily.
    p.process(&ins, &mut outs, &cx());
    for _ in 0..4 {
        assert_no_alloc(|| p.process(&ins, &mut outs, &cx()));
    }
    assert!(!label.is_empty());
}

#[test]
fn split_processors_do_not_allocate() {
    let vst3 =
        LoadedPlugin::from_entry_points(stave_host::entry_points!(stave_tilt_vst3), config())
            .unwrap()
            .split();
    exercise("vst3", (Box::new(vst3.0), vst3.1));
    // SAFETY: Tilt's `clap_entry` is a `clap_plugin_entry`.
    let entry = unsafe {
        &*(std::ptr::addr_of!(stave_tilt_vst3::clap_entry)
            as *const clap_sys::entry::clap_plugin_entry)
    };
    let clap = ClapInstance::from_entry(entry, config()).unwrap().split();
    exercise("clap", (Box::new(clap.0), clap.1));
    exercise(
        "stage",
        Opened::open(Path::new("stage:filter/peak"), config())
            .unwrap()
            .split(),
    );
}
