//! **Noise bursts** — white and pink, at stepped levels: how the device
//! responds to dense broadband material from near-silence to full scale.
//!
//! Each burst is [`BURST_SECONDS`](super::layout::BURST_SECONDS) long
//! with 5 ms raised-cosine edges, normalised so its *peak* is the step's
//! level (the noise's crest factor is about 11 dB, so the 0 dB burst is
//! near −11 dB RMS and never exceeds full scale). Pink is Paul Kellet's
//! refined filter (−3 dB/octave within ±0.05 dB from 10 Hz up) over the
//! same white source.

use super::layout::{BURST_GAP, BURST_SECONDS, NOISE_LEVELS_DB};
use crate::level;
use crate::rng::Rng;

/// White or pink.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Color {
    White,
    Pink,
}

/// The bursts, one per level, each followed by its gap.
pub fn bursts(sample_rate: f64, color: Color, seed: u64) -> Vec<f32> {
    let burst = (BURST_SECONDS * sample_rate) as usize;
    let gap = (BURST_GAP * sample_rate) as usize;
    let edge = (0.005 * sample_rate) as usize;
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(NOISE_LEVELS_DB.len() * (burst + gap));
    for &db in &NOISE_LEVELS_DB {
        let mut pink = Pink::default();
        let mut b: Vec<f32> = (0..burst)
            .map(|_| {
                let w = rng.gaussian();
                (match color {
                    Color::White => w,
                    Color::Pink => pink.next(w),
                }) as f32
            })
            .collect();
        for i in 0..edge.min(burst / 2) {
            let g = (0.5 - 0.5 * (core::f64::consts::PI * i as f64 / edge as f64).cos()) as f32;
            b[i] *= g;
            b[burst - 1 - i] *= g;
        }
        level::normalise_peak(&mut b, level::amplitude(db));
        out.extend_from_slice(&b);
        out.resize(out.len() + gap, 0.0);
    }
    out
}

/// Paul Kellet's refined pink filter.
#[derive(Default)]
struct Pink {
    b: [f64; 7],
}

impl Pink {
    fn next(&mut self, w: f64) -> f64 {
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.1538520;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        out
    }
}
