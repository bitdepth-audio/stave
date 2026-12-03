//! **Guitar** — DI guitar phrases, drawn at random (seeded) from four
//! kinds of playing: single-note pentatonic riffs, palm-muted power-chord
//! chugs, ringing power chords, and open-chord strumming. Tempo, key,
//! rhythm and dynamics vary phrase to phrase.

use super::phrase::{chord, Note, Phrase};
use super::pickup;
use super::pluck::Pluck;
use crate::rng::Rng;

/// Phrase peaks, dB re full scale: a soft passage to a hard-picked one
/// on a hot pickup.
const LEVELS_DB: [f64; 6] = [-24.0, -18.0, -12.0, -8.0, -4.0, 0.0];
/// Roots (MIDI): E2, G2, A2, B2, D3.
const ROOTS: [f64; 5] = [40.0, 43.0, 45.0, 47.0, 50.0];
const PENTATONIC: [f64; 5] = [0.0, 3.0, 5.0, 7.0, 10.0];
const OPEN_SHAPES: [&[f64]; 4] = [
    &[43.0, 47.0, 50.0, 55.0, 59.0, 67.0],
    &[48.0, 52.0, 55.0, 60.0, 64.0],
    &[50.0, 57.0, 62.0, 66.0],
    &[40.0, 47.0, 52.0, 55.0, 59.0, 64.0],
];

/// `seconds` of DI guitar from `seed`.
pub fn guitar(sample_rate: f64, seconds: f64, seed: u64) -> Vec<f32> {
    super::phrase::fill(
        sample_rate,
        seconds,
        seed,
        &LEVELS_DB,
        pickup::GUITAR,
        phrase,
    )
}

fn phrase(rng: &mut Rng) -> Phrase {
    let beat = 60.0 / rng.range(85.0, 170.0);
    let root = rng.pick(&ROOTS);
    let notes = match rng.below(4) {
        0 => riff(rng, beat, root),
        1 => chugs(rng, beat, root),
        2 => ringing(rng, beat, root),
        _ => strum(rng, beat),
    };
    Phrase {
        notes,
        seconds: 8.0 * beat,
    }
}

fn riff(rng: &mut Rng, beat: f64, root: f64) -> Vec<Note> {
    let per_beat = rng.pick(&[2usize, 2, 4]);
    let step = beat / per_beat as f64;
    let mut degree = rng.below(5) as i64;
    let mut notes = Vec::new();
    for i in 0..8 * per_beat {
        if !rng.chance(0.8) {
            continue;
        }
        degree = (degree + rng.pick(&[-2i64, -1, -1, 1, 1, 2])).clamp(0, 11);
        let note = root + 12.0 * (degree / 5) as f64 + PENTATONIC[(degree % 5) as usize];
        let accent = if i % per_beat == 0 { 0.2 } else { 0.0 };
        let velocity = (rng.range(0.45, 0.8) + accent).min(1.0);
        notes.push(Note {
            at: i as f64 * step,
            pluck: Pluck {
                note,
                velocity,
                hold: step * rng.range(0.5, 1.0),
                decay: rng.range(1.5, 3.0),
                brightness: 0.45 + 0.45 * velocity,
                position: rng.range(0.1, 0.18),
                tone: rng.range(0.7, 0.85),
            },
        });
    }
    notes
}

fn chugs(rng: &mut Rng, beat: f64, root: f64) -> Vec<Note> {
    let per_beat = rng.pick(&[2usize, 4]);
    let step = beat / per_beat as f64;
    let shape = [root, root + 7.0, root + 12.0];
    let mut notes = Vec::new();
    for i in 0..8 * per_beat {
        let accent = if i % per_beat == 0 { 1.0 } else { 0.75 };
        let ring = rng.chance(0.12);
        let base = Pluck {
            note: 0.0,
            velocity: rng.range(0.75, 0.95) * accent,
            hold: if ring { 2.0 * step } else { 0.9 * step },
            decay: if ring { 2.5 } else { rng.range(0.15, 0.25) },
            brightness: if ring { 0.85 } else { 0.3 },
            position: if ring { 0.12 } else { 0.08 },
            tone: if ring { 0.8 } else { 0.3 },
        };
        notes.extend(chord(i as f64 * step, &shape, 0.004, true, base));
    }
    notes
}

fn ringing(rng: &mut Rng, beat: f64, root: f64) -> Vec<Note> {
    let mut notes = Vec::new();
    for bar in 0..4 {
        let r = root + rng.pick(&PENTATONIC);
        let base = Pluck {
            note: 0.0,
            velocity: rng.range(0.6, 1.0),
            hold: 1.9 * beat,
            decay: rng.range(2.5, 3.5),
            brightness: 0.85,
            position: 0.12,
            tone: 0.8,
        };
        notes.extend(chord(
            2.0 * bar as f64 * beat,
            &[r, r + 7.0, r + 12.0],
            0.008,
            true,
            base,
        ));
    }
    notes
}

fn strum(rng: &mut Rng, beat: f64) -> Vec<Note> {
    // Down, down-up, up-down-up (beats; true = down stroke).
    const PATTERN: [(f64, bool, f64); 6] = [
        (0.0, true, 1.0),
        (1.0, true, 0.8),
        (1.5, false, 0.55),
        (2.5, false, 0.6),
        (3.0, true, 0.85),
        (3.5, false, 0.55),
    ];
    let mut notes = Vec::new();
    for bar in 0..2 {
        let shape = rng.pick(&OPEN_SHAPES);
        for (k, &(at, down, vel)) in PATTERN.iter().enumerate() {
            let next = PATTERN.get(k + 1).map_or(4.0, |p| p.0);
            let base = Pluck {
                note: 0.0,
                velocity: 0.8 * vel * rng.range(0.85, 1.0),
                hold: (next - at) * beat,
                decay: 3.5,
                brightness: if down { 0.7 } else { 0.85 },
                position: 0.18,
                tone: 0.7,
            };
            notes.extend(chord(
                (4.0 * bar as f64 + at) * beat,
                shape,
                0.012,
                down,
                base,
            ));
        }
    }
    notes
}
