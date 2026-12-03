//! Expression reaches an Audio Unit at its frame: Apple's DLSMusicDevice
//! (General MIDI, on every Mac) holds a released note while the sustain
//! pedal (CC64) is down, and bends with pitch bend.

#![cfg(target_os = "macos")]

use std::num::NonZeroUsize;

use stave_core::{Event, NoteEvent};
use stave_host::au::AuInstance;
use stave_host::config::{HostConfig, SampleRate};
use stave_host::realtime::{Block, Expression, ExpressionKind, Processor};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 512;

fn dls() -> Option<Box<dyn Processor>> {
    let config = HostConfig {
        sample_rate: SampleRate::new(RATE).unwrap(),
        max_block: NonZeroUsize::new(BLOCK).unwrap(),
        ..HostConfig::default()
    };
    match AuInstance::open("Apple: DLSMusicDevice", config) {
        Ok(au) => Some(Box::new(au.split().0)),
        Err(e) => {
            eprintln!("DLSMusicDevice not available ({e}): skipped");
            None
        }
    }
}

/// Run `seconds` with a note on at block 0 and off at block `off`,
/// `expression` sent in block 0 (at the frames it names); the left
/// channel.
fn run(
    p: &mut dyn Processor,
    seconds: f64,
    off: usize,
    key: i16,
    expression: &[Expression],
) -> Vec<f32> {
    let blocks = (seconds * RATE) as usize / BLOCK;
    let mut left = vec![0.0f32; blocks * BLOCK];
    let mut right = vec![0.0f32; BLOCK];
    for b in 0..blocks {
        let notes = match b {
            0 => vec![Event::note(10, NoteEvent::on(key, 0.9))],
            b if b == off => vec![Event::note(0, NoteEvent::off(key, 0.0))],
            _ => vec![],
        };
        let expr = if b == 0 { expression } else { &[] };
        let cx = Block::new(&notes, &[]).with_expression(expr);
        let l = &mut left[b * BLOCK..(b + 1) * BLOCK];
        p.process(&[], &mut [l, &mut right], &cx);
    }
    left
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64
}

/// Zero crossings per second: a rough pitch.
fn crossings(x: &[f32]) -> f64 {
    let n = x
        .windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count();
    n as f64 / (x.len() as f64 / RATE)
}

#[test]
fn the_sustain_pedal_holds_a_released_note() {
    let Some(mut plain) = dls() else { return };
    let Some(mut pedalled) = dls() else { return };
    let off = 20; // ≈ 0.21 s
    let sustain = [Expression::new(
        0,
        0,
        ExpressionKind::Cc { cc: 64, value: 1.0 },
    )];
    let a = run(&mut *plain, 1.5, off, 60, &[]);
    let b = run(&mut *pedalled, 1.5, off, 60, &sustain);
    let held = |x: &[f32]| energy(&x[(off * BLOCK) + (0.4 * RATE) as usize..]);
    let before = |x: &[f32]| energy(&x[..off * BLOCK]);
    eprintln!(
        "before off: {:.3e} vs {:.3e}; after: {:.3e} vs {:.3e}",
        before(&a),
        before(&b),
        held(&a),
        held(&b)
    );
    assert!(before(&a) > 1e-6, "the note sounds");
    assert!(
        held(&b) > 10.0 * held(&a),
        "with the pedal down the note rings on after its note-off"
    );
}

#[test]
fn pitch_bend_bends_the_note() {
    let Some(mut plain) = dls() else { return };
    let Some(mut bent) = dls() else { return };
    // A sine-like GM patch is not guaranteed; compare the same patch bent.
    let up = [Expression::new(0, 0, ExpressionKind::PitchBend(1.0))];
    let a = run(&mut *plain, 0.5, usize::MAX, 69, &[]);
    let b = run(&mut *bent, 0.5, usize::MAX, 69, &up);
    let (fa, fb) = (crossings(&a[BLOCK * 4..]), crossings(&b[BLOCK * 4..]));
    eprintln!("crossings/s: {fa:.0} plain, {fb:.0} bent up");
    // GM's default bend range is ±2 semitones: ×1.12.
    assert!(fb > fa * 1.06, "bent up sounds higher");
}
