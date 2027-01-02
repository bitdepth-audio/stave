//! The song's harmony crosses the CLAP boundary: stave-host sends
//! [`Block::harmony`] as an event in the space `clap.event-registry`
//! names, and a stave plugin (written here, exported as CLAP by
//! stave-clap and opened in-process) reads it back from its own
//! `Block::harmony`. A block without harmony reaches the plugin as none.

use std::num::NonZeroUsize;

use stave::prelude::*;
use stave_core::HarmonyContext;
use stave_harmony::{parse, parse_key};
use stave_host::clap::ClapInstance;
use stave_host::config::{HostConfig, SampleRate};
use stave_host::realtime::{Block as HostBlock, Processor};

const BLOCK: usize = 32;

/// Writes the harmony it is given into its first output channel: the
/// eight wire bytes in frames 0..8, or −1 everywhere without one.
pub struct Listener;

impl Plugin for Listener {
    const INFO: Info = Info {
        id: "com.stave.test.harmony-listener",
        name: "Harmony Listener",
        vendor: "stave tests",
        ..Info::EFFECT
    };
    type Params = NoParams;

    fn new(_params: &Arc<NoParams>, _telemetry: &Telemetry) -> Self {
        Listener
    }

    fn process(&mut self, block: &mut Block<'_>) {
        let harmony = block.harmony().copied();
        let out = block.output().channel_mut(0);
        out.fill(-1.0);
        if let Some(h) = harmony {
            for (y, b) in out.iter_mut().zip(h.to_bytes()) {
                *y = f32::from(b);
            }
        }
    }
}

stave::export!(Listener);

fn heard(p: &mut dyn Processor, harmony: Option<HarmonyContext>) -> Option<HarmonyContext> {
    let ins = vec![vec![0.0f32; BLOCK]; p.layout().inputs];
    let mut outs = vec![vec![0.0f32; BLOCK]; p.layout().outputs];
    let ins: Vec<&[f32]> = ins.iter().map(|c| &c[..]).collect();
    let mut o: Vec<&mut [f32]> = outs.iter_mut().map(|c| &mut c[..]).collect();
    p.process(
        &ins,
        &mut o,
        &HostBlock::new(&[], &[]).with_harmony(harmony),
    );
    let first = &outs[0];
    if first.iter().all(|&y| y == -1.0) {
        return None;
    }
    let bytes: [u8; 8] = std::array::from_fn(|i| first[i] as u8);
    Some(HarmonyContext::from_bytes(bytes).expect("the plugin echoes valid bytes"))
}

#[test]
fn a_stave_clap_plugin_reads_the_hosts_harmony() {
    let config = HostConfig {
        sample_rate: SampleRate::new(48_000.0).unwrap(),
        max_block: NonZeroUsize::new(BLOCK).unwrap(),
        ..HostConfig::default()
    };
    // SAFETY: `clap_entry` is a `clap_plugin_entry` (stave-clap asserts
    // its layout against the C header).
    let entry =
        unsafe { &*(std::ptr::addr_of!(clap_entry) as *const clap_sys::entry::clap_plugin_entry) };
    let (mut p, _c) = ClapInstance::from_entry(entry, config)
        .expect("the listener opens as CLAP")
        .split();

    let dm = HarmonyContext::new(parse_key("D minor").ok(), Some(&parse("Am7/G").unwrap()));
    assert_eq!(heard(&mut p, Some(dm)), Some(dm));
    let nc = HarmonyContext::new(parse_key("Eb major").ok(), None);
    assert_eq!(heard(&mut p, Some(nc)), Some(nc), "a key with N.C.");
    assert_eq!(heard(&mut p, None), None, "no harmony from the host");
}
