//! The true-peak meter held against the continuous waveform, not against
//! another meter. Every signal here is band-limited and its peak between
//! the samples is known:
//!
//! - a steady tone peaks at its amplitude, whatever its phase;
//! - a band-limited impulse `sinc(b·(t − t₀))` peaks at 1, at `t₀`;
//! - a sum of tones is evaluated from its formula on a grid 64 times
//!   finer than the samples (within 0.003 dB of its peak below 0.48 fs).
//!
//! White noise has no such formula (its spectrum runs to Nyquist, where
//! no finite interpolator is exact), so it is read against a 64×
//! reference interpolator with 512 Kaiser-windowed taps, built here.
//!
//! A meter that reconstructs `n` points per sample can miss a tone's
//! crest by half a grid step, so it may read low by
//! `20·log₁₀ cos(π·f / (n·fs))`: 0.17 dB at fs/4 and 0.69 dB at Nyquist
//! for BS.1770-4's 4× (its annex 2 states that bound).

use std::f64::consts::{PI, TAU};

use stave_measure::loudness::{LevelMeasure, TruePeak};

const RATE: f64 = 48_000.0;
/// The continuous peak of every signal with a formula.
const PEAK: f64 = 0.5;

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// The meter's reading over the true level, dB: negative reads low.
fn error(meter: TruePeak, signal: &Signal) -> f64 {
    meter.measure(&[&signal.samples], RATE).unwrap() - db(signal.peak)
}

/// The least and the greatest [`error`] over `signals`.
fn errors(meter: TruePeak, signals: &[Signal]) -> (f64, f64) {
    signals
        .iter()
        .map(|s| error(meter, s))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), e| {
            (lo.min(e), hi.max(e))
        })
}

/// The most a meter reconstructing `oversampling` points per sample may
/// read under a tone at `frequency` (cycles per sample), dB.
fn grid_loss(oversampling: usize, frequency: f64) -> f64 {
    db((PI * frequency / oversampling as f64).cos())
}

struct Signal {
    samples: Vec<f32>,
    /// Its continuous peak, linear.
    peak: f64,
}

/// 0 → 1 → 0 over `len`, with raised-cosine edges `edge` long: a signal
/// under it starts and stops without an overshoot of its own.
fn fade(at: f64, len: f64, edge: f64) -> f64 {
    let u = (at.min(len - at) / edge).clamp(0.0, 1.0);
    0.5 - 0.5 * (PI * u).cos()
}

/// A steady tone at `frequency` (cycles per sample).
fn tone(frequency: f64, phase: f64) -> Signal {
    let n = 4_800;
    Signal {
        samples: (0..n)
            .map(|i| {
                let t = i as f64;
                (PEAK * fade(t, (n - 1) as f64, 1_200.0) * (TAU * frequency * t + phase).sin())
                    as f32
            })
            .collect(),
        peak: PEAK,
    }
}

/// A tone at `frequency` at 64 phases across its half cycle.
fn tones(frequency: f64) -> Vec<Signal> {
    (0..64)
        .map(|k| tone(frequency, PI * f64::from(k) / 64.0))
        .collect()
}

/// An impulse band-limited to `bandwidth` of Nyquist, its crest `offset`
/// of the way from one sample to the next.
fn impulse(bandwidth: f64, offset: f64) -> Signal {
    let n = 4_096;
    Signal {
        samples: (0..n)
            .map(|i| {
                let t = PI * bandwidth * (f64::from(i) - f64::from(n / 2) - offset);
                (PEAK * if t == 0.0 { 1.0 } else { t.sin() / t }) as f32
            })
            .collect(),
        peak: PEAK,
    }
}

/// The impulse with its crest at every 32nd of a sample.
fn impulses(bandwidth: f64) -> Vec<Signal> {
    (1..32)
        .map(|k| impulse(bandwidth, f64::from(k) / 32.0))
        .collect()
}

/// Uniform in [0, 1), seeded.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Points per sample the formula of [`multitone`] is evaluated at.
const DENSE: usize = 64;

/// 32 tones of random frequency below `top` (cycles per sample) and
/// random phase: noise with a formula, scaled so its peak is [`PEAK`].
fn multitone(seed: u64, top: f64) -> Signal {
    let n = 2_048;
    let mut random = Random(seed);
    let parts: Vec<(f64, f64)> = (0..32)
        .map(|_| (top * random.next(), TAU * random.next()))
        .collect();
    let dense: Vec<f64> = (0..n * DENSE)
        .map(|i| {
            let t = i as f64 / DENSE as f64;
            fade(t, (n - 1) as f64, 256.0)
                * parts
                    .iter()
                    .map(|(f, phase)| (TAU * f * t + phase).sin())
                    .sum::<f64>()
        })
        .collect();
    let peak = dense.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    Signal {
        samples: dense
            .iter()
            .step_by(DENSE)
            .map(|v| (PEAK * v / peak) as f32)
            .collect(),
        peak: PEAK,
    }
}

fn multitones(top: f64) -> Vec<Signal> {
    (1..=4).map(|seed| multitone(seed, top)).collect()
}

/// The zeroth-order modified Bessel function of the first kind.
fn bessel_i0(x: f64) -> f64 {
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..64 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
    }
    sum
}

/// The reference reading: the largest magnitude of `x` reconstructed at
/// 64 points per sample by a sinc under a Kaiser window (β = 14) 256
/// samples to each side, with silence outside `x`.
fn reference_peak(x: &[f32]) -> f64 {
    const HALF: usize = 256;
    const POINTS: usize = 64;
    let padded: Vec<f64> = std::iter::repeat_n(0.0, HALF)
        .chain(x.iter().map(|&v| f64::from(v)))
        .chain(std::iter::repeat_n(0.0, HALF))
        .collect();
    let mut peak = x.iter().fold(0.0f64, |m, &v| m.max(f64::from(v).abs()));
    for point in 1..POINTS {
        let fraction = point as f64 / POINTS as f64;
        let taps: Vec<f64> = (0..2 * HALF)
            .map(|k| {
                let t = k as f64 - HALF as f64 + 1.0 - fraction;
                let across = t / HALF as f64;
                let window =
                    bessel_i0(14.0 * (1.0 - across * across).max(0.0).sqrt()) / bessel_i0(14.0);
                (PI * t).sin() / (PI * t) * window
            })
            .collect();
        let gain: f64 = taps.iter().sum();
        for window in padded.windows(2 * HALF) {
            let y: f64 = taps.iter().zip(window).map(|(h, v)| h * v).sum();
            peak = peak.max((y / gain).abs());
        }
    }
    peak
}

/// White noise (uniform, independent samples), with its reference peak.
fn white(seed: u64) -> Signal {
    let mut random = Random(seed);
    let samples: Vec<f32> = (0..2_048)
        .map(|_| (0.25 * (2.0 * random.next() - 1.0)) as f32)
        .collect();
    let peak = reference_peak(&samples);
    Signal { samples, peak }
}

fn whites() -> Vec<Signal> {
    (1..=4).map(white).collect()
}

/// Tone frequencies (cycles per sample) the meters are held to.
const TONES: [f64; 6] = [0.125, 0.25, 1.0 / 3.0, 0.4, 0.45, 0.49];

/// Reads every tone no lower than its grid allows and never high.
fn holds_tones_to_its_grid(meter: TruePeak) {
    for frequency in TONES {
        let (low, high) = errors(meter, &tones(frequency));
        let floor = grid_loss(meter.oversampling(), frequency);
        println!(
            "{}x{} tone {frequency:.3} fs: {low:+.3} .. {high:+.3} dB (grid allows {floor:+.3})",
            meter.oversampling(),
            meter.half_taps()
        );
        assert!(low >= floor - 0.005, "{frequency} fs reads {low:+.3} dB");
        assert!(high <= 0.002, "{frequency} fs reads {high:+.3} dB");
    }
}

/// The signals without a grid formula, by name.
fn broadband() -> Vec<(&'static str, Vec<Signal>)> {
    vec![
        ("impulse to Nyquist", impulses(1.0)),
        ("impulse to 0.9 Nyquist", impulses(0.9)),
        ("32 tones below 0.40 fs", multitones(0.40)),
        ("32 tones below 0.45 fs", multitones(0.45)),
        ("32 tones below 0.48 fs", multitones(0.48)),
        ("white noise against the 64x reference", whites()),
    ]
}

/// Reads each of [`broadband`] within its entry of `bounds`: the lowest
/// and the highest error allowed, dB.
fn holds_broadband(meter: TruePeak, bounds: [(f64, f64); 6]) {
    let mut outside = Vec::new();
    for ((name, signals), (floor, ceiling)) in broadband().into_iter().zip(bounds) {
        let (low, high) = errors(meter, &signals);
        let line = format!(
            "{}x{} {name}: {low:+.3} .. {high:+.3} dB",
            meter.oversampling(),
            meter.half_taps()
        );
        println!("{line}");
        if low < floor || high > ceiling {
            outside.push(format!("{line}, allowed {floor:+.3} .. {ceiling:+.3}"));
        }
    }
    assert!(outside.is_empty(), "{}", outside.join("\n"));
}

#[test]
fn a_quarter_rate_tone_at_45_degrees_reads_its_amplitude() {
    // Every sample at ±0.707 of the amplitude, the crest midway.
    let signal = tone(0.25, PI / 4.0);
    let sample_peak = signal.samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!((db(f64::from(sample_peak) / PEAK) + 3.01).abs() < 0.01);
    assert!(error(TruePeak::default(), &signal).abs() < 0.001);
    assert!(error(TruePeak::FINE, &signal).abs() < 0.001);
}

#[test]
fn both_meters_read_tones_within_their_grids() {
    holds_tones_to_its_grid(TruePeak::default());
    holds_tones_to_its_grid(TruePeak::FINE);
}

/// How far outside its measured span a meter's white-noise reading may
/// fall, dB. The spans below are the readings printed on aarch64 macOS
/// (the lowest and highest of the four seeds). The noise is integer
/// arithmetic, the same samples on every platform, so a reading moves
/// between platforms only through `sin` and `cos` in the two kernels
/// (the meter's and the reference's): a last bit of a tap, far below a
/// millionth of a dB. The margin is there for that and for a change of
/// kernel that is no change of sound; 0.02 dB is the margin the tone
/// and impulse rows above already keep.
const NOISE_MARGIN: f64 = 0.02;

#[test]
fn the_bs1770_meter_reads_broadband_peaks_within_its_measured_bounds() {
    // Its 32 taps roll off from 0.41 fs: content above reads low, and
    // (its phase bent) now and then high.
    holds_broadband(
        TruePeak::default(),
        [
            (-0.55, 0.002),
            (-0.21, 0.002),
            (-0.16, 0.002),
            (-0.18, 0.002),
            (-0.27, 0.14),
            (-1.014 - NOISE_MARGIN, -0.194 + NOISE_MARGIN),
        ],
    );
}

#[test]
fn the_fine_meter_reads_broadband_peaks_within_its_measured_bounds() {
    holds_broadband(
        TruePeak::FINE,
        [
            (-0.23, 0.002),
            (-0.02, 0.002),
            (-0.01, 0.002),
            (-0.015, 0.002),
            (-0.04, 0.02),
            (-0.502 - NOISE_MARGIN, -0.117 + NOISE_MARGIN),
        ],
    );
}

#[test]
fn sixty_four_points_from_512_taps_read_the_continuous_peak() {
    // The meter other crates' tests take as their reference, on the
    // signals with a formula.
    let reference = TruePeak::new(64, 256);
    let signals = [
        ("fs/4 at 45 degrees", tone(0.25, PI / 4.0)),
        ("0.4 fs", tone(0.4, 0.1)),
        ("impulse to 0.9 Nyquist", impulse(0.9, 0.5)),
        ("32 tones below 0.45 fs", multitone(1, 0.45)),
    ];
    for (name, signal) in signals {
        let error = error(reference, &signal);
        println!("64x256 {name}: {error:+.4} dB");
        assert!(error.abs() < 0.005, "{name} reads {error:+.4} dB");
    }
}
