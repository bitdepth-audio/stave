//! The real-time API on an instrument (Pluck, linked in-process as
//! CLAP and VST3): notes reach the plugin at their sample offsets inside
//! one `process` call.

use std::num::NonZeroUsize;

use stave_core::controls::{ControlMacro, ControlPage, Role};
use stave_core::params::ParamId;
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

/// A C4 + G4 chord for four blocks, `bend` semitones of per-note pitch
/// sent at the second block to the note with id `target`.
fn chord(p: &mut dyn Processor, target: i32, bend: f32) -> Vec<f32> {
    use stave_core::{NoteExpressionKind, NoteRef};
    let mut heard = Vec::new();
    for block in 0..4 {
        let mut out = vec![vec![0.0f32; BLOCK]; p.layout().outputs];
        let events = match block {
            0 => vec![
                Event::note(0, NoteEvent::on(60, 1.0).with_id(1)),
                Event::note(0, NoteEvent::on(67, 1.0).with_id(2)),
            ],
            1 => vec![Event::note_expression(
                0,
                NoteRef::id(target),
                NoteExpressionKind::Pitch,
                bend,
            )],
            _ => vec![],
        };
        let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
        p.process(&[], &mut outs, &Block::new(&events, &[]));
        heard.extend_from_slice(&out[0]);
    }
    heard
}

/// Per-note pitch reaches Pluck through each format's own per-note
/// input (CLAP note expressions, VST3 note expression values the host
/// sends because Pluck's controller declares tuning): bending one note
/// of a chord changes what sounds, while a bend naming no sounding note
/// changes nothing.
fn hears_per_note_pitch(mut open: impl FnMut() -> Box<dyn Processor>) {
    let still = chord(&mut *open(), 1, 0.0);
    let nobody = chord(&mut *open(), 99, 12.0);
    let bent = chord(&mut *open(), 1, 12.0);
    let other = chord(&mut *open(), 2, 12.0);
    assert_eq!(nobody, still, "a bend for no sounding note moves nothing");
    let differs = |a: &[f32], b: &[f32]| a.iter().zip(b).any(|(x, y)| (x - y).abs() > 1e-4);
    assert!(differs(&bent, &still), "the bend reached the plugin");
    assert!(differs(&bent, &other), "and moved only the note it named");
}

#[test]
fn clap_instruments_hear_per_note_pitch() {
    hears_per_note_pitch(|| {
        // SAFETY: as above.
        let entry = unsafe {
            &*(std::ptr::addr_of!(stave_pluck::clap_entry)
                as *const clap_sys::entry::clap_plugin_entry)
        };
        Box::new(
            ClapInstance::from_entry(entry, config())
                .expect("pluck opens as CLAP")
                .split()
                .0,
        )
    });
}

#[test]
fn vst3_instruments_hear_per_note_pitch() {
    hears_per_note_pitch(|| {
        let loaded =
            LoadedPlugin::from_entry_points(stave_host::entry_points!(stave_pluck), config())
                .expect("pluck loads");
        Box::new(loaded.split().0)
    });
}

/// Pluck's controller description, read back through `IStaveControls`
/// (Tilt's, through both formats, is in controls_readback.rs).
#[test]
fn vst3_instruments_hand_the_host_their_controller_declaration() {
    let (_p, c) = LoadedPlugin::from_entry_points(stave_host::entry_points!(stave_pluck), config())
        .expect("pluck loads")
        .split();
    let controls = c.controls().expect("pluck declares controls");
    let mut slots = [None; 8];
    slots[..3].copy_from_slice(&[Some(ParamId(1)), Some(ParamId(2)), Some(ParamId(3))]);
    assert_eq!(
        controls.pages,
        vec![ControlPage {
            name: "Pluck".into(),
            slots
        }]
    );
    assert_eq!(
        controls.macros,
        vec![
            ControlMacro {
                name: "Ring".into(),
                targets: vec![(ParamId(1), 0.0, 1.0), (ParamId(2), 0.2, 0.8)],
            },
            ControlMacro {
                name: "Brightness".into(),
                targets: vec![(ParamId(2), 0.0, 1.0)],
            },
        ]
    );
    assert_eq!(
        controls.roles,
        vec![
            (ParamId(1), Role::Decay),
            (ParamId(2), Role::Tone),
            (ParamId(3), Role::Gain),
        ]
    );
}
