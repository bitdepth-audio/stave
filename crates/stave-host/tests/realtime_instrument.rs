//! The real-time API on an instrument (Pluck, linked in-process as
//! CLAP and VST3): notes reach the plugin at their sample offsets inside
//! one `process` call.

use std::num::NonZeroUsize;

use stave_core::{Event, NoteEvent};
use stave_host::clap::ClapInstance;
use stave_host::config::{HostConfig, SampleRate};
use stave_host::plugin::LoadedPlugin;
use stave_host::realtime::{Block, Processor};

const BLOCK: usize = 128;

fn config() -> HostConfig {
    HostConfig {
        sample_rate: SampleRate::new(48_000.0).unwrap(),
        max_block: NonZeroUsize::new(BLOCK).unwrap(),
        ..HostConfig::default()
    }
}

/// The first frame that sounds when a note starts at `frame` of the
/// second of two blocks.
fn first_sound(p: &mut dyn Processor, frame: usize) -> Option<usize> {
    assert_eq!(p.layout().inputs, 0, "an instrument");
    let mut out = vec![vec![0.0f32; BLOCK]; p.layout().outputs];
    for block in 0..2 {
        let notes = [Event::note(frame, NoteEvent::on(60, 1.0))];
        let notes = if block == 1 { &notes[..] } else { &[] };
        let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
        p.process(&[], &mut outs, &Block::new(notes, &[]));
    }
    out[0].iter().position(|v| *v != 0.0)
}

#[test]
fn clap_instruments_hear_notes_at_their_offsets() {
    // SAFETY: Pluck's `clap_entry` is a `clap_plugin_entry` (stave-clap
    // asserts its layout against the C header).
    let entry = unsafe {
        &*(std::ptr::addr_of!(stave_pluck::clap_entry) as *const clap_sys::entry::clap_plugin_entry)
    };
    let (mut p, c) = ClapInstance::from_entry(entry, config())
        .expect("pluck opens as CLAP")
        .split();
    assert_eq!(c.name(), "Stave Pluck");
    assert_eq!(first_sound(&mut p, 90), Some(90));
}

#[test]
fn vst3_instruments_hear_notes_at_their_offsets() {
    let (mut p, _c) =
        LoadedPlugin::from_entry_points(stave_host::entry_points!(stave_pluck), config())
            .expect("pluck loads")
            .split();
    assert_eq!(first_sound(&mut p, 90), Some(90));
}
