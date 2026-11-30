//! **Phrases** — procedural DI performance: phrases of plucked notes,
//! each at its own dynamic, run through a pickup, laid end to end with
//! short breaths between (the last notes of one phrase ring under the
//! next, as playing does). The phrase content comes from
//! [`guitar`](super::guitar) and [`bass`](super::bass); this module lays
//! them out.

use super::pickup::{self, Pickup};
use super::pluck::{pluck, Pluck};
use crate::level;
use crate::rng::Rng;

/// A note in a phrase, `at` seconds from the phrase's start.
#[derive(Copy, Clone, Debug)]
pub struct Note {
    pub at: f64,
    pub pluck: Pluck,
}

/// One phrase: its notes and how long it lasts, seconds (notes may ring
/// past).
pub struct Phrase {
    pub notes: Vec<Note>,
    pub seconds: f64,
}

/// Seconds a phrase's last notes may ring past its end.
const RING: f64 = 1.0;
/// Silence kept at the segment's end, seconds (with a fade into it).
const END: f64 = 0.3;

/// `seconds` of phrases from `make`, seeded by `seed`. Each phrase
/// peaks at a level drawn from `levels_db` (dB re full scale: a quiet
/// passage to a hard-hit one).
pub fn fill(
    sample_rate: f64,
    seconds: f64,
    seed: u64,
    levels_db: &[f64],
    pickup: Pickup,
    make: fn(&mut Rng) -> Phrase,
) -> Vec<f32> {
    let total = (seconds * sample_rate) as usize;
    let mut out = vec![0.0f32; total];
    let mut rng = Rng::new(seed);
    let mut t = 0.05;
    // A phrase that does not fit the time left is redrawn (a shorter
    // one may); after this many misses the segment is full.
    let mut misses = 0;
    while misses < 8 {
        let phrase = make(&mut rng);
        if t + phrase.seconds > seconds - END {
            misses += 1;
            continue;
        }
        let mut buf = vec![0.0f32; ((phrase.seconds + RING) * sample_rate) as usize];
        for n in &phrase.notes {
            let note = pluck(sample_rate, n.pluck, &mut rng);
            add_at(&mut buf, (n.at * sample_rate) as usize, &note);
        }
        pickup::apply(&mut buf, pickup, sample_rate);
        level::normalise_peak(&mut buf, level::amplitude(rng.pick(levels_db)));
        add_at(&mut out, (t * sample_rate) as usize, &buf);
        t += phrase.seconds + rng.range(0.05, 0.4);
    }
    let fade = (END * sample_rate) as usize;
    let from = total.saturating_sub(fade);
    for (i, v) in out[from..].iter_mut().enumerate() {
        *v *= (1.0 - i as f64 / (fade / 2).max(1) as f64).max(0.0) as f32;
    }
    if level::peak(&out) > 1.0 {
        level::normalise_peak(&mut out, 1.0);
    }
    out
}

fn add_at(out: &mut [f32], start: usize, x: &[f32]) {
    for (o, v) in out.iter_mut().skip(start).zip(x) {
        *o += v;
    }
}

/// Notes of a strummed or picked chord: `notes` low to high, `spread`
/// seconds apart, down (low first) or up, each string a little softer.
pub fn chord(at: f64, notes: &[f64], spread: f64, down: bool, base: Pluck) -> Vec<Note> {
    let mut order = notes.to_vec();
    if !down {
        order.reverse();
    }
    order
        .into_iter()
        .enumerate()
        .map(|(i, note)| Note {
            at: at + i as f64 * spread,
            pluck: Pluck {
                note,
                velocity: base.velocity * (1.0 - 0.06 * i as f64),
                ..base
            },
        })
        .collect()
}
