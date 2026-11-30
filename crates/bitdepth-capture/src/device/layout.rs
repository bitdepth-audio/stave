//! **Layout** — the `bitdepth-capture-v1` signal, segment by segment.
//! The table in the module docs ([`super`]) is this table.

use crate::segment::Role;

/// What a segment is made of.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Silence,
    /// The calibration chirp, then silence.
    Blip,
    /// Exponential sweeps at [`SWEEP_LEVELS_DB`].
    Sweeps,
    /// White-noise bursts at [`NOISE_LEVELS_DB`].
    WhiteNoise,
    /// Pink-noise bursts at [`NOISE_LEVELS_DB`].
    PinkNoise,
    /// Sine level ramps at [`RAMP_HZ`].
    Ramps,
    /// Procedural DI guitar from a seed.
    Guitar(u64),
    /// Procedural DI bass from a seed.
    Bass(u64),
}

/// One row: name, role, seconds, content.
pub type Row = (&'static str, Role, f64, Content);

/// Sweep peak levels, dB re the send level; each sweep is
/// [`SWEEP_SECONDS`] then [`SWEEP_GAP`] of silence.
pub const SWEEP_LEVELS_DB: [f64; 4] = [-30.0, -18.0, -6.0, 0.0];
pub const SWEEP_SECONDS: f64 = 3.0;
pub const SWEEP_GAP: f64 = 0.5;
/// Noise-burst peak levels, dB re the send level; each burst is
/// [`BURST_SECONDS`] then [`BURST_GAP`] of silence.
pub const NOISE_LEVELS_DB: [f64; 5] = [-40.0, -30.0, -20.0, -10.0, 0.0];
pub const BURST_SECONDS: f64 = 1.0;
pub const BURST_GAP: f64 = 0.25;
/// Ramp tones; each ramps −40 → 0 dB over [`RAMP_SECONDS`], back down
/// over as long, then [`RAMP_GAP`] of silence.
pub const RAMP_HZ: [f64; 2] = [110.0, 1000.0];
pub const RAMP_SECONDS: f64 = 4.0;
pub const RAMP_GAP: f64 = 0.5;

const CAL: Role = Role::Calibration;
const TRAIN: Role = Role::Train;
const VALIDATION: Role = Role::Validation;

/// The signal, in order. Seeds differ between the training and the
/// validation material, so validation phrases are never heard in
/// training; `repeat_a` and `repeat_b` are the same samples.
pub const TABLE: &[Row] = &[
    ("lead_in", CAL, 0.5, Content::Silence),
    ("blip_start", CAL, 0.25, Content::Blip),
    ("silence_1", CAL, 1.0, Content::Silence),
    ("sweeps", TRAIN, 14.0, Content::Sweeps),
    ("silence_2", CAL, 1.0, Content::Silence),
    ("white_noise", TRAIN, 6.25, Content::WhiteNoise),
    ("pink_noise", TRAIN, 6.25, Content::PinkNoise),
    ("silence_3", CAL, 1.0, Content::Silence),
    ("ramps", TRAIN, 17.0, Content::Ramps),
    ("silence_4", CAL, 1.0, Content::Silence),
    ("guitar", TRAIN, 70.0, Content::Guitar(0x6175_0001)),
    ("bass", TRAIN, 35.0, Content::Bass(0x6261_0002)),
    ("silence_5", CAL, 1.0, Content::Silence),
    ("repeat_a", TRAIN, 6.0, Content::Guitar(0x7265_0003)),
    ("silence_6", CAL, 1.0, Content::Silence),
    ("repeat_b", TRAIN, 6.0, Content::Guitar(0x7265_0003)),
    ("silence_7", CAL, 1.0, Content::Silence),
    (
        "validation_guitar",
        VALIDATION,
        18.0,
        Content::Guitar(0x7661_0004),
    ),
    (
        "validation_bass",
        VALIDATION,
        9.0,
        Content::Bass(0x7662_0005),
    ),
    ("silence_8", CAL, 1.0, Content::Silence),
    ("blip_end", CAL, 0.25, Content::Blip),
    ("tail", CAL, 0.75, Content::Silence),
];
