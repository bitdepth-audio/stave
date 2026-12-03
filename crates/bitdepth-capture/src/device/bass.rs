//! **Bass** — DI bass phrases, drawn at random (seeded) from three kinds
//! of playing: root-fifth-octave eighths, pentatonic quarter-note lines,
//! and bright octave pops. Tempo, key and dynamics vary phrase to phrase.

use super::phrase::{Note, Phrase};
use super::pickup;
use super::pluck::Pluck;
use crate::rng::Rng;

/// Phrase peaks, dB re full scale.
const LEVELS_DB: [f64; 5] = [-20.0, -14.0, -9.0, -5.0, -1.0];
/// Roots (MIDI): E1, G1, A1, B1, D2.
const ROOTS: [f64; 5] = [28.0, 31.0, 33.0, 35.0, 38.0];
const PENTATONIC: [f64; 5] = [0.0, 3.0, 5.0, 7.0, 10.0];

/// `seconds` of DI bass from `seed`.
pub fn bass(sample_rate: f64, seconds: f64, seed: u64) -> Vec<f32> {
    super::phrase::fill(sample_rate, seconds, seed, &LEVELS_DB, pickup::BASS, phrase)
}

fn phrase(rng: &mut Rng) -> Phrase {
    let beat = 60.0 / rng.range(80.0, 150.0);
    let root = rng.pick(&ROOTS);
    let kind = rng.below(3);
    let (per_beat, intervals): (usize, &[f64]) = match kind {
        0 => (2, &[0.0, 0.0, 7.0, 12.0]),
        1 => (1, &PENTATONIC),
        _ => (rng.pick(&[2usize, 4]), &[0.0, 12.0]),
    };
    let step = beat / per_beat as f64;
    let bright = kind == 2;
    let mut notes = Vec::new();
    for i in 0..8 * per_beat {
        if !rng.chance(0.85) {
            continue;
        }
        let interval = if kind == 2 {
            intervals[i % 2]
        } else {
            rng.pick(intervals)
        };
        let accent = if i % per_beat == 0 { 0.15 } else { 0.0 };
        let velocity = (rng.range(0.55, 0.85) + accent).min(1.0);
        notes.push(Note {
            at: i as f64 * step,
            pluck: Pluck {
                note: root + interval,
                velocity,
                hold: step * rng.range(0.6, 0.95),
                decay: rng.range(1.2, 2.2),
                brightness: if bright { 0.9 } else { rng.range(0.35, 0.6) },
                position: rng.range(0.2, 0.3),
                tone: if bright { 0.8 } else { rng.range(0.4, 0.6) },
            },
        });
    }
    Phrase {
        notes,
        seconds: 8.0 * beat,
    }
}
