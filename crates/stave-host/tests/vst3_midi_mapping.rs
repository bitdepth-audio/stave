//! Expression into a real VST3 instrument through its `IMidiMapping`: set
//! `STAVE_TEST_VST3_INSTRUMENT` to an installed instrument's `.vst3`
//! (one that maps controllers, as JUCE plugins and Serum 2 do). The
//! sustain pedal (CC64) must reach the mapped parameter and hold a
//! released note. Without it the test does nothing: the stub in
//! `plugin/midi_map.rs` covers the cache itself.

use std::num::NonZeroUsize;
use std::path::Path;

use stave_core::{Event, NoteEvent};
use stave_host::config::{HostConfig, SampleRate};
use stave_host::plugin::LoadedPlugin;
use stave_host::realtime::{Block, Expression, ExpressionKind, Processor};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 256;
/// The note is released at this block (≈ 0.1 s) …
const OFF: usize = 20;
/// … and listened to from this one (≈ 0.21 s) to 0.5 s.
const FROM: usize = 40;

/// The left channel of a held-then-released note, `expression` sent in
/// the first block; and how much expression the plugin did not map.
fn run(path: &Path, expression: &[Expression]) -> (Vec<f32>, u64) {
    let config = HostConfig {
        sample_rate: SampleRate::new(RATE).unwrap(),
        max_block: NonZeroUsize::new(BLOCK).unwrap(),
        ..HostConfig::default()
    };
    let (mut p, _c) = LoadedPlugin::open(path, config)
        .expect("the instrument loads")
        .split();
    let outputs = p.layout().outputs;
    let blocks = (0.5 * RATE) as usize / BLOCK;
    let mut left = vec![0.0f32; blocks * BLOCK];
    let mut rest = vec![vec![0.0f32; BLOCK]; outputs.saturating_sub(1)];
    for b in 0..blocks {
        let notes = match b {
            0 => vec![Event::note(0, NoteEvent::on(57, 0.9))],
            OFF => vec![Event::note(0, NoteEvent::off(57, 0.0))],
            _ => vec![],
        };
        let expr = if b == 0 { expression } else { &[] };
        let mut outs: Vec<&mut [f32]> = vec![&mut left[b * BLOCK..(b + 1) * BLOCK]];
        outs.extend(rest.iter_mut().map(|o| &mut o[..]));
        p.process(
            &[],
            &mut outs,
            &Block::new(&notes, &[]).with_expression(expr),
        );
    }
    (left, p.stats().unmapped_expression)
}

#[test]
fn the_sustain_pedal_reaches_a_mapped_vst3_parameter() {
    let Ok(path) = std::env::var("STAVE_TEST_VST3_INSTRUMENT") else {
        eprintln!("STAVE_TEST_VST3_INSTRUMENT not set: skipped");
        return;
    };
    let path = Path::new(&path);
    let pedal = [Expression::new(
        0,
        0,
        ExpressionKind::Cc { cc: 64, value: 1.0 },
    )];
    let (plain, _) = run(path, &[]);
    let (held, unmapped) = run(path, &pedal);
    assert_eq!(unmapped, 0, "the instrument maps CC64 through IMidiMapping");
    let energy = |x: &[f32]| x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
    let tail = |x: &[f32]| energy(&x[FROM * BLOCK..]);
    eprintln!(
        "{}: before release {:.3}; after: plain {:.3}, pedal {:.3}",
        path.display(),
        energy(&plain[..OFF * BLOCK]),
        tail(&plain),
        tail(&held)
    );
    assert!(energy(&plain[..OFF * BLOCK]) > 1e-3, "the note sounds");
    assert!(
        tail(&held) > 10.0 * tail(&plain) + 1e-3,
        "the pedal holds the note past its release"
    );
}
