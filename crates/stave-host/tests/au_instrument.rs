//! The Audio Unit path end to end on an instrument: Pluck, linked
//! in-process, registered with AudioToolbox and driven by notes through
//! `MusicDeviceMIDIEvent` (see `au_common`).

#![cfg(target_os = "macos")]

mod au_common;

use au_common::{energy, BLOCK};
use stave_core::{Event, NoteEvent};
use stave_host::au::AuInstance;
use stave_host::instance::Instance;

fn pluck() -> AuInstance {
    au_common::open(b"aumu", "stave tests: Pluck", stave_pluck::StaveAUFactory)
}

#[test]
fn sounds_on_notes_and_only_then() {
    let mut p = pluck();
    assert!(p.layout().is_instrument(), "{:?}", p.layout());
    let mut left = vec![0.0f32; BLOCK];
    let mut right = vec![0.0f32; BLOCK];
    p.process(&[], &mut [&mut left, &mut right], &[]);
    assert_eq!(energy(&left), 0.0, "silent before a note");
    let on = [Event::note(17, NoteEvent::on(57, 0.9))];
    p.process(&[], &mut [&mut left, &mut right], &on);
    assert!(
        left[..17].iter().all(|v| *v == 0.0),
        "the note starts at its frame"
    );
    assert!(energy(&left) > 1e-4, "a plucked string sounds");
}

#[test]
fn passes_the_validation_suite() {
    au_common::passes_the_validation_suite(pluck);
}

/// A C4 + G4 chord (note ids 1 and 2) for six blocks, `bend` semitones
/// of per-note pitch sent at the second block to the note with id
/// `target`; the left channel.
fn chord(p: &mut dyn stave_host::realtime::Processor, target: i32, bend: f32) -> Vec<f32> {
    use stave_core::{NoteExpressionKind, NoteRef};
    use stave_host::realtime::Block;
    let mut heard = Vec::new();
    for block in 0..6 {
        let mut out = vec![vec![0.0f32; BLOCK]; p.layout().outputs];
        let events = match block {
            0 => vec![
                Event::note(0, NoteEvent::on(60, 1.0).with_id(1)),
                Event::note(0, NoteEvent::on(67, 1.0).with_id(2)),
            ],
            1 => vec![Event::note_expression(
                3,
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

/// Pluck declares per-note pitch, so as an Audio Unit it asks for MIDI
/// 2.0, and the host sends per-note expression through
/// `MusicDeviceMIDIEventList`: bending one note of a chord moves only
/// it, a bend for no sounding note moves nothing, and the render nulls
/// against the same score played through CLAP note expressions.
#[test]
fn hears_per_note_pitch_as_midi_2() {
    let au = |target, bend| chord(&mut pluck().split().0, target, bend);
    let still = au(1, 0.0);
    let bent = au(1, 7.0);
    assert_eq!(
        au(99, 7.0),
        still,
        "a bend for no sounding note moves nothing"
    );
    let differs = |a: &[f32], b: &[f32]| a.iter().zip(b).any(|(x, y)| (x - y).abs() > 1e-4);
    assert!(differs(&bent, &still), "the bend reached the plugin");
    assert!(
        differs(&bent, &au(2, 7.0)),
        "and moved only the note it named"
    );
    // SAFETY: Pluck's `clap_entry` is a `clap_plugin_entry` (stave-clap
    // asserts its layout against the C header).
    let entry = unsafe {
        &*(std::ptr::addr_of!(stave_pluck::clap_entry) as *const clap_sys::entry::clap_plugin_entry)
    };
    let mut clap = stave_host::clap::ClapInstance::from_entry(entry, au_common::config())
        .expect("pluck opens as CLAP")
        .split()
        .0;
    let direct = chord(&mut clap, 1, 7.0);
    let worst = bent
        .iter()
        .zip(&direct)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        worst <= 1e-6,
        "AU (MIDI 2.0) vs CLAP note expression: {worst:e}"
    );
}
