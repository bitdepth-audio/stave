//! **Device captures** — amps, preamps, pedals, modellers: the data to
//! train a neural model of a nonlinear device.
//!
//! ```text
//! let plan = device::Plan::new(48_000)?;
//! let send = plan.signal();                       // play this
//! let result = device::analyze(&plan, &recorded)?; // aligned output + quality
//! ```
//!
//! ## The signal, `bitdepth-capture-v1`
//!
//! 197.25 s (3 min 17 s) at any rate ≥ 32 kHz, deterministic (every
//! random choice is seeded), peaking at the send level (default 0 dBFS;
//! levels below are relative to it):
//!
//! | segment             | role        | seconds | content |
//! |---------------------|-------------|--------:|---------|
//! | `lead_in`           | calibration |    0.50 | silence |
//! | `blip_start`        | calibration |    0.25 | 40 ms chirp 200 Hz–16 kHz at −6 dB, then silence |
//! | `silence_1`         | calibration |    1.00 | silence (noise floor) |
//! | `sweeps`            | train       |   14.00 | 3 s log sweeps 20 Hz–20 kHz at −30, −18, −6, 0 dB, 0.5 s gaps |
//! | `silence_2`         | calibration |    1.00 | silence |
//! | `white_noise`       | train       |    6.25 | 1 s bursts peaking −40, −30, −20, −10, 0 dB, 0.25 s gaps |
//! | `pink_noise`        | train       |    6.25 | the same, pink |
//! | `silence_3`         | calibration |    1.00 | silence |
//! | `ramps`             | train       |   17.00 | 110 Hz and 1 kHz sines, −40 → 0 → −40 dB over 8 s each, 0.5 s gaps |
//! | `silence_4`         | calibration |    1.00 | silence |
//! | `guitar`            | train       |   70.00 | procedural DI guitar (riffs, chugs, ringing chords, strums) |
//! | `bass`              | train       |   35.00 | procedural DI bass (root-fifth lines, pentatonic lines, octave pops) |
//! | `silence_5`         | calibration |    1.00 | silence |
//! | `repeat_a`          | train       |    6.00 | DI guitar |
//! | `silence_6`         | calibration |    1.00 | silence |
//! | `repeat_b`          | train       |    6.00 | `repeat_a` again, sample for sample |
//! | `silence_7`         | calibration |    1.00 | silence |
//! | `validation_guitar` | validation  |   18.00 | DI guitar, seeds never used in training |
//! | `validation_bass`   | validation  |    9.00 | DI bass, seeds never used in training |
//! | `silence_8`         | calibration |    1.00 | silence |
//! | `blip_end`          | calibration |    0.25 | the chirp again |
//! | `tail`              | calibration |    0.75 | silence |
//!
//! Validation is 27 s, 13.7 % of the signal. The DI material is
//! Karplus–Strong strings (stave-play's recipe) through a resonant
//! pickup low-pass, phrase by phrase at peaks from −24 to 0 dB (guitar)
//! and −20 to −1 dB (bass); the repository holds no DI recordings that
//! could ship.
//!
//! ## Analysis ([`analyze()`])
//!
//! * **Latency** from the start blip; the end blip must agree within
//!   `Plan::max_drift_frames` (default 1 frame over 196 s, about 0.1
//!   ppm), else the capture is refused with the drift in ppm.
//! * **Alignment:** the latency is removed, so `output[n]` answers
//!   `input[n]`, and the output is exactly the signal's length.
//! * **Clipping** on the aligned return (runs at full scale).
//! * **Noise floor:** the median power of the silences' second halves.
//! * **Repeatability:** the ESR between `repeat_a` and `repeat_b`.

mod analyze;
mod bass;
mod blip;
mod guitar;
mod latency;
mod layout;
mod noise;
mod phrase;
mod pickup;
mod plan;
mod pluck;
mod tones;

pub use analyze::{analyze, DeviceResult};
pub use plan::{Plan, SIGNAL_ID};
