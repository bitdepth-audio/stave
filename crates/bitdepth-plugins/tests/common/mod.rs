//! Opening installed Bitdepth plugins as inserts and running blocks
//! through them directly.
#![allow(dead_code)]

use std::path::PathBuf;

use bitdepth_engine::{Event, InlinePool, ProcessContext, Processor, Transport};
use bitdepth_plugins::{
    Format, Insert, InsertControl, InsertProcessor, Kind, PluginId, PluginInfo,
};

pub const RATE: f64 = 48_000.0;
pub const BLOCK: usize = 128;

/// `~/Library/Audio/Plug-Ins/VST3/<name>.vst3` as a catalog entry.
pub fn vst3(name: &str) -> PluginInfo {
    let home = std::env::var_os("HOME").expect("HOME is set");
    let path = PathBuf::from(home).join(format!("Library/Audio/Plug-Ins/VST3/{name}.vst3"));
    assert!(path.is_dir(), "{} is installed", path.display());
    PluginInfo {
        id: PluginId::Bundle(path),
        name: name.into(),
        vendor: "Bitdepth Audio".into(),
        format: Format::Vst3,
        kind: Kind::Unknown,
    }
}

/// BitdepthAnvil opened at the test rate and block, prepared for it.
pub fn anvil() -> (InsertProcessor, InsertControl) {
    let (mut p, c) = Insert::open(&vst3("BitdepthAnvil"), RATE, BLOCK).expect("Anvil opens");
    p.prepare(RATE, BLOCK);
    (p, c)
}

/// A stereo tone, `n` frames from frame `from`.
pub fn tone(from: usize, n: usize) -> Vec<f32> {
    (from..from + n)
        .map(|i| (i as f32 * 0.031).sin() * 0.3)
        .collect()
}

/// One stereo block of `tone` through `p`, with `events` at `transport`.
/// Returns the left output.
pub fn block(
    p: &mut InsertProcessor,
    index: usize,
    events: &[Event],
    transport: Transport,
) -> Vec<f32> {
    let x = tone(index * BLOCK, BLOCK);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let inputs: [&[f32]; 2] = [&x, &x];
    let mut outputs: [&mut [f32]; 2] = [&mut l, &mut r];
    let mut cx = ProcessContext {
        inputs: &inputs,
        outputs: &mut outputs,
        frames: BLOCK,
        events,
        transport,
        harmony: None,
        pool: &InlinePool,
    };
    p.process(&mut cx);
    l
}

/// The first frame where `a` and `b` differ.
pub fn first_difference(a: &[f32], b: &[f32]) -> Option<usize> {
    a.iter().zip(b).position(|(x, y)| x != y)
}

/// The index of the first writable parameter whose name contains one of
/// `words` (case-insensitive).
pub fn param(c: &InsertControl, words: &[&str]) -> u32 {
    let found = c
        .params()
        .iter()
        .position(|p| !p.read_only && words.iter().any(|w| p.name.to_lowercase().contains(w)));
    found.unwrap_or_else(|| {
        panic!(
            "none of {words:?} in {:?}",
            c.params().iter().map(|p| &p.name).collect::<Vec<_>>()
        )
    }) as u32
}
