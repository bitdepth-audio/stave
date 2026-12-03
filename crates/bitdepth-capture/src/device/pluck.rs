//! **Pluck** — one Karplus–Strong string note, DI-like: a noise burst
//! low-passed by pick brightness and combed at the pick position excites
//! a delay loop with a two-point averaging filter, a tone one-pole and an
//! allpass for fine tuning. The same recipe as stave-play's built-in
//! guitar material (`tools/stave-play/src/voicing/builtin.rs`).

use crate::rng::Rng;

/// How a string is plucked.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Pluck {
    /// MIDI note number.
    pub note: f64,
    /// 0 … 1, scales the excitation.
    pub velocity: f64,
    /// Seconds before a 10 ms release (the note may die sooner).
    pub hold: f64,
    /// T60 of the fundamental, seconds.
    pub decay: f64,
    /// 0 dark … 1 bright excitation.
    pub brightness: f64,
    /// Pick position as a fraction of the string (the comb notch).
    pub position: f64,
    /// The loop's one-pole coefficient: 1 bright, lower damps the highs
    /// faster (a palm mute, a round bass).
    pub tone: f64,
}

pub fn midi_hz(note: f64) -> f64 {
    440.0 * 2f64.powf((note - 69.0) / 12.0)
}

/// The note's samples at `sample_rate`.
pub fn pluck(sample_rate: f64, p: Pluck, rng: &mut Rng) -> Vec<f32> {
    let hz = midi_hz(p.note);
    let period = sample_rate / hz;
    // The two-point filter delays by s, the tone one-pole by (1 − a)/a
    // at low frequencies; the allpass supplies the fraction in [0.1, 1.1).
    let s = 0.5;
    let a = p.tone.clamp(0.05, 1.0);
    let filters = s + (1.0 - a) / a;
    let mut delay = (period - filters).floor().max(2.0) as usize;
    let mut frac = (period - filters - delay as f64).max(0.0);
    if frac < 0.1 && delay > 2 {
        delay -= 1;
        frac += 1.0;
    }
    let ap = (1.0 - frac) / (1.0 + frac);
    let loop_gain = 10f64.powf(-3.0 / (p.decay * hz));
    let len = ((p.hold + 0.02) * sample_rate) as usize;

    let coef = 0.15 + 0.8 * p.brightness;
    let mut lp = 0.0;
    let mut exc: Vec<f64> = (0..delay)
        .map(|_| {
            lp += coef * (rng.bipolar() - lp);
            lp
        })
        .collect();
    let notch = ((p.position * delay as f64).round() as usize).clamp(1, delay - 1);
    for i in (notch..exc.len()).rev() {
        exc[i] -= exc[i - notch];
    }

    let mut line = vec![0.0f64; delay];
    let (mut idx, mut prev, mut ap_x, mut ap_y, mut tone) = (0usize, 0.0, 0.0, 0.0, 0.0);
    let release = (0.01 * sample_rate) as usize;
    let hold = (p.hold * sample_rate) as usize;
    let (mut dc_x, mut dc_y) = (0.0, 0.0);
    (0..len)
        .map(|n| {
            let d = line[idx];
            let avg = (1.0 - s) * d + s * prev;
            prev = d;
            tone += a * (avg - tone);
            let y = ap * tone + ap_x - ap * ap_y;
            ap_x = tone;
            ap_y = y;
            let mut v = loop_gain * y;
            if let Some(e) = exc.get(n) {
                v += e * p.velocity;
            }
            line[idx] = v;
            idx = (idx + 1) % line.len();
            dc_y = v - dc_x + 0.995 * dc_y;
            dc_x = v;
            let env = if n < hold {
                1.0
            } else {
                1.0 - ((n - hold) as f64 / release as f64).min(1.0)
            };
            (dc_y * env) as f32
        })
        .collect()
}
