//! A real `.clap` bundle from disk, through `Opened::open` like every
//! tool: set `STAVE_TEST_CLAP` to its path (scripts/bundle-clap.sh makes
//! one from any stave plugin; installed ones live in
//! ~/Library/Audio/Plug-Ins/CLAP). Without it the test does nothing: the
//! linked-entry tests cover the host itself.

use std::num::NonZeroUsize;
use std::path::Path;

use stave_host::config::HostConfig;
use stave_host::opened::Opened;
use stave_host::realtime::{Block, ParamChange};

const BLOCK: usize = 128;

fn config() -> HostConfig {
    HostConfig {
        max_block: NonZeroUsize::new(BLOCK).unwrap(),
        ..HostConfig::default()
    }
}

#[test]
fn a_clap_bundle_opens_processes_and_takes_a_change_at_its_offset() {
    let Ok(path) = std::env::var("STAVE_TEST_CLAP") else {
        eprintln!("STAVE_TEST_CLAP not set: skipped");
        return;
    };
    let path = Path::new(&path);

    // As an offline instance: what bench/validate/play see.
    let mut opened = Opened::open(path, config()).expect("the bundle opens");
    assert!(matches!(opened, Opened::Clap(_)));
    let name = opened.name();
    let inst = opened.instance();
    let l = inst.layout();
    let params = inst.params();
    eprintln!(
        "{name}: {} in / {} out, {} params, latency {}",
        l.inputs,
        l.outputs,
        params.len(),
        inst.latency()
    );
    let tone: Vec<f32> = (0..4 * BLOCK)
        .map(|i| (i as f32 * 0.07).sin() * 0.25)
        .collect();
    let ins: Vec<&[f32]> = (0..l.inputs).map(|_| &tone[..]).collect();
    let mut out = vec![vec![0.0f32; tone.len()]; l.outputs];
    let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
    inst.process(&ins, &mut outs, &[]);
    assert!(out.iter().flatten().all(|v| v.is_finite()));
    let state = inst.save_state();
    eprintln!("state: {:?} bytes", state.as_ref().map(Vec::len));

    // Split: every continuous, automatable param moved at frame 77 of one
    // block; the block must match an unchanged run up to there. (Discrete
    // and non-automatable params are excluded: stave's runtime, like many
    // plugins, applies a mode switch at the block start, which is the
    // plugin's choice, not the host's delivery.)
    let run = |change: bool| {
        let (mut p, mut c) = Opened::open(path, config()).expect("opens").split();
        let targets: Vec<(u32, f64)> = c
            .params()
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.read_only && p.step_count == 0 && !p.flags.non_automatable)
            .map(|(i, p)| {
                (
                    i as u32,
                    if (p.default - p.max).abs() > (p.default - p.min).abs() {
                        p.max
                    } else {
                        p.min
                    },
                )
            })
            .collect();
        let changes: Vec<ParamChange> = targets
            .into_iter()
            .filter_map(|(i, v)| c.change(77, i, v))
            .collect();
        let mut out = vec![vec![0.0f32; BLOCK]; p.layout().outputs];
        for block in 0..3 {
            let ins: Vec<&[f32]> = (0..p.layout().inputs)
                .map(|_| &tone[block * BLOCK..(block + 1) * BLOCK])
                .collect();
            let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
            let cs = if change && block == 2 {
                &changes[..]
            } else {
                &[]
            };
            p.process(&ins, &mut outs, &Block::new(&[], cs));
        }
        let notices = c.poll();
        eprintln!("notices: {notices:?}");
        out.swap_remove(0)
    };
    let (a, again) = (run(false), run(false));
    if a != again {
        eprintln!("two unchanged runs differ (a nondeterministic plugin): offset not checked");
        return;
    }
    let b = run(true);
    // Reported, not asserted: the host delivers every change at frame 77
    // (the linked-entry tests hold that hard), but a plugin may apply a
    // continuous param at its block start (coefficients recomputed per
    // block) or read ahead (a lookahead limiter), and then its output
    // moves earlier. Set STAVE_TEST_CLAP_STRICT=1 to require 77.
    let first = a.iter().zip(&b).position(|(x, y)| x != y);
    eprintln!("first changed frame: {first:?}");
    if std::env::var_os("STAVE_TEST_CLAP_STRICT").is_some() {
        assert!(
            first.is_none_or(|f| f >= 77),
            "the change showed before its frame: {first:?}"
        );
    }
}
