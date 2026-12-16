//! The crate's tone analyses held against each other on the same
//! material: where two define the same quantity they read the same
//! number, and where they differ the difference is the stated one.
//!
//! - Aliasing: [`alias_report`] (behind [`ToneWindow::alias`]) and
//!   [`classify`] (behind `SteppedTone`), two readings of one split of
//!   the spectrum, and the suite's [`analysis::aliasing`] all sum the
//!   bins that are not multiples of the tone's. They differ in the reference (every harmonic, or the
//!   fundamental alone), in the Nyquist bin (`alias_report` leaves it
//!   out) and in the band (the suite's starts at 20 Hz).
//! - THD: [`tone::analyze`] and the suite's [`Harmonics::thd`] are the
//!   harmonics' RMS over the fundamental.
//! - THD+N: `tone::analyze` counts everything but the fundamental up to
//!   Nyquist; the suite's [`analysis::thd_n`] only 20 Hz to 20 kHz.

use stave_measure::aliasing::{alias_report, classify};
use stave_measure::signal::Sine;
use stave_measure::spectrum::fft;
use stave_measure::suite::analysis::{self, bins, Harmonics};
use stave_measure::suite::excitation::Excitation;
use stave_measure::suite::period::Period;
use stave_measure::tone::{analyze, ToneAnalysis};
use stave_measure::tone_window::ToneWindow;
use stave_measure::AUDIBLE_MAX_HZ;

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

/// A memoryless nonlinearity.
#[derive(Clone, Copy, Debug)]
enum Shaper {
    Tanh { drive: f32, bias: f32 },
    Clip { drive: f32, floor: f32 },
    Cubic { square: f32, cube: f32 },
    Fold { drive: f32 },
}

impl Shaper {
    fn seeded(random: &mut Random, kind: u32) -> Self {
        let (a, b) = (random.next() as f32, random.next() as f32 - 0.5);
        match kind % 4 {
            0 => Shaper::Tanh {
                drive: 0.5 + 7.5 * a,
                bias: b,
            },
            1 => Shaper::Clip {
                drive: 0.5 + 7.5 * a,
                floor: -0.6 + 0.3 * b,
            },
            2 => Shaper::cubic(a, b),
            _ => Shaper::Fold {
                drive: 0.5 + 7.5 * a,
            },
        }
    }

    fn cubic(a: f32, b: f32) -> Self {
        Shaper::Cubic {
            square: 0.3 * b,
            cube: 0.4 * a,
        }
    }

    fn tick(self, x: f32) -> f32 {
        match self {
            Shaper::Tanh { drive, bias } => (drive * x + bias).tanh(),
            Shaper::Clip { drive, floor } => (drive * x).clamp(floor, 0.6),
            Shaper::Cubic { square, cube } => x + square * x * x + cube * x * x * x,
            Shaper::Fold { drive } => (drive * x).sin(),
        }
    }
}

/// `(sample rate, window)` pairs: the Nyquist bin is audible at 32 kHz.
const WINDOWS: [(f64, usize); 3] = [(48_000.0, 8192), (44_100.0, 4096), (32_000.0, 4096)];

fn amplitude_ratio_db(a: f64, b: f64) -> f64 {
    20.0 * (a / b).log10()
}

#[test]
fn alias_report_is_classify_without_the_nyquist_bin() {
    let mut random = Random(7);
    let mut worst = 0.0f64;
    for seed in 0..40u32 {
        let shaper = Shaper::seeded(&mut random, seed);
        for (rate, window) in WINDOWS {
            // Odd bins, an even one, and a power of two (which divides
            // the Nyquist bin, so that bin is one of its harmonics).
            for bin in [41, 171, 683, 1365, 300, 512] {
                let tone = ToneWindow {
                    bin,
                    window,
                    sample_rate: rate,
                    amplitude: 0.25 + 0.7 * random.next(),
                    warmup_windows: 0,
                };
                for noisy in [false, true] {
                    let mut noise = Random(u64::from(seed) + 99);
                    let capture = tone.capture(|x: f32| {
                        let hiss = if noisy {
                            (1e-3 * (noise.next() - 0.5)) as f32
                        } else {
                            0.0
                        };
                        shaper.tick(x) + hiss
                    });
                    let report = alias_report(&capture, bin, rate);
                    let point = classify(&capture, bin, rate);
                    // The Nyquist bin's power over the fundamental's.
                    let (mut re, mut im) = (capture.clone(), vec![0.0; window]);
                    fft(&mut re, &mut im);
                    let power = |b: usize| re[b] * re[b] + im[b] * im[b];
                    let nyquist = power(window / 2) / power(bin);
                    let ratio = |db: f64| 10f64.powf(db / 10.0);
                    let (harmonics, inharmonic, audible) = (
                        ratio(point.harmonics_db),
                        ratio(point.inharmonic_db),
                        ratio(point.audible_db),
                    );
                    let on_a_harmonic = (window / 2) % bin == 0;
                    let nyquist_audible = !on_a_harmonic && rate / 2.0 <= AUDIBLE_MAX_HZ;
                    let signal = 1.0 + harmonics - if on_a_harmonic { nyquist } else { 0.0 };
                    for (name, read, both, counted) in [
                        ("full", report.full_db, inharmonic, !on_a_harmonic),
                        ("audible", report.audible_db, audible, nyquist_audible),
                    ] {
                        // classify's sum is alias_report's plus the Nyquist bin.
                        let ours = ratio(read) * signal + if counted { nyquist } else { 0.0 };
                        let error = (ours - both).abs() / both.max(1e-25);
                        worst = worst.max(error);
                        assert!(
                            error < 1e-9,
                            "{name}: {shaper:?} bin {bin} of {window} at {rate} Hz: {ours:e} against {both:e}"
                        );
                    }
                }
            }
        }
    }
    eprintln!("alias_report against classify less the Nyquist bin: worst relative error {worst:e}");
}

/// One case whose every figure has a formula. `x + s·x² + c·x³` on a
/// tone of amplitude `A` puts out the fundamental at `A + ¾·c·A³`, a
/// second harmonic of `½·s·A²` and a third of `¼·c·A³` (and DC). At bin
/// 819 of 4096 the second harmonic is bin 1638, below Nyquist, and the
/// third is bin 2457, above it: it folds onto bin 4096 − 2457 = 1639,
/// the bin beside the second harmonic and no multiple of 819. So the
/// harmonics are the second alone and the aliasing is the third alone,
/// at 19.2 kHz (audible) at 48 kHz and at 20.01 kHz (not) at 50 kHz.
#[test]
fn a_cubic_on_a_tone_folds_its_third_harmonic_by_the_formula() {
    let (bin, window) = (819usize, 4096usize);
    let (a, s, c) = (0.8f64, 0.3f64, 0.4f64);
    let capture: Vec<f64> = (0..window)
        .map(|i| {
            let x = a * (std::f64::consts::TAU * (bin * i) as f64 / window as f64).sin();
            x + s * x * x + c * x * x * x
        })
        .collect();
    let fundamental = a + 0.75 * c * a.powi(3);
    let second = 0.5 * s * a * a;
    let third = 0.25 * c * a.powi(3);
    let db = |amplitude: f64| 20.0 * amplitude.log10();
    let asr = third * third / (fundamental * fundamental + second * second);
    let close = |got: f64, want: f64, what: &str| {
        assert!((got - want).abs() < 1e-6, "{what}: {got} against {want}");
    };
    for (rate, audible) in [(48_000.0, true), (50_000.0, false)] {
        let fold_hz = 1_639.0 * rate / window as f64;
        assert_eq!(fold_hz <= AUDIBLE_MAX_HZ, audible);
        let point = classify(&capture, bin, rate);
        close(point.hz, bin as f64 * rate / window as f64, "tone");
        close(point.fundamental_db, db(fundamental), "fundamental");
        close(point.harmonics_db, db(second / fundamental), "harmonics");
        close(point.inharmonic_db, db(third / fundamental), "inharmonic");
        close(point.worst_db, db(third / fundamental), "worst bin");
        close(point.worst_hz, fold_hz, "worst bin's frequency");
        assert!((point.asr / asr - 1.0).abs() < 1e-9, "asr {}", point.asr);
        let report = alias_report(&capture, bin, rate);
        close(
            report.full_db,
            10.0 * asr.log10(),
            "alias_report, full band",
        );
        if audible {
            close(point.audible_db, db(third / fundamental), "audible");
            close(
                report.audible_db,
                10.0 * asr.log10(),
                "alias_report, audible",
            );
        } else {
            // Nothing but rounding is left below 20 kHz.
            assert!(point.audible_db < -250.0, "{}", point.audible_db);
            assert!(report.audible_db < -250.0, "{}", report.audible_db);
        }
    }
}

#[test]
fn thd_is_one_number_in_every_analysis() {
    let mut random = Random(11);
    let (mut same_capture, mut same_shaper) = (0.0f64, 0.0f64);
    for _ in 0..40 {
        // Polynomials at low tones fold nothing, so their THD does not
        // depend on the tone or the rate.
        let shaper = Shaper::cubic(random.next() as f32, random.next() as f32 - 0.5);
        let amplitude = 0.25 + 0.7 * random.next();
        for (rate, window) in WINDOWS {
            for hz in [240.0, 1_000.0, 4_000.0] {
                let bin = ((hz * window as f64 / rate).round() as usize) | 1;
                let tone = ToneWindow {
                    bin,
                    window,
                    sample_rate: rate,
                    amplitude,
                    warmup_windows: 0,
                };
                let capture = tone.capture(|x: f32| shaper.tick(x));
                let point = classify(&capture, bin, rate);
                let narrow: Vec<f32> = capture.iter().map(|&v| v as f32).collect();
                let report = analyze(
                    &narrow,
                    &ToneAnalysis {
                        input: Sine {
                            frequency_hz: tone.frequency(),
                            amplitude,
                            sample_rate: rate,
                        },
                        max_harmonic_hz: rate,
                    },
                );
                let thd = report.thd_pct / 100.0;
                let classified = 10f64.powf(point.harmonics_db / 20.0);
                same_capture = same_capture.max(amplitude_ratio_db(thd, classified).abs());
                // The suite, on the nearest tone of a 20 ms period.
                if rate == 32_000.0 {
                    continue;
                }
                let period = Period::units(6);
                let suite_bin = period.bin_near(hz);
                let stimulus = Excitation::sine(period, suite_bin, amplitude);
                let n = period.samples(rate);
                let out: Vec<f64> = (0..n)
                    .map(|i| f64::from(shaper.tick(stimulus.at(i as f64 / rate) as f32)))
                    .collect();
                let wanted: Vec<u32> = (0..=3).map(|h| h * suite_bin).collect();
                let harmonics = Harmonics::of(&bins(&out, period, rate, &wanted), suite_bin, 3);
                same_shaper = same_shaper.max(amplitude_ratio_db(thd, harmonics.thd()).abs());
            }
        }
    }
    eprintln!("THD: tone::analyze against classify {same_capture:e} dB, against the suite {same_shaper:e} dB");
    assert!(same_capture < 1e-6, "{same_capture:e} dB on one capture");
    assert!(same_shaper < 1e-3, "{same_shaper:e} dB on one shaper");
}

#[test]
fn thd_plus_noise_differs_only_by_its_band() {
    // x + x²/2 at 15 kHz and 96 kHz: the one distortion product is the
    // second harmonic at 30 kHz, below Nyquist and above the audible band.
    let (rate, period) = (96_000.0, Period::units(6));
    let bin = period.bin_near(15_000.0);
    let stimulus = Excitation::sine(period, bin, 0.5);
    let n = period.samples(rate);
    let out: Vec<f64> = (0..n)
        .map(|i| {
            let x = stimulus.at(i as f64 / rate) as f32;
            f64::from(x + 0.5 * x * x)
        })
        .collect();
    let narrow: Vec<f32> = out.iter().map(|&v| v as f32).collect();
    let report = analyze(
        &narrow,
        &ToneAnalysis {
            input: Sine {
                frequency_hz: period.hz(bin),
                amplitude: 0.5,
                sample_rate: rate,
            },
            max_harmonic_hz: rate,
        },
    );
    // 0.5·(0.5)²/2 over 0.5: 12.5 %.
    assert!((report.thd_pct - 12.5).abs() < 1e-3, "{report:?}");
    assert!((report.thdn_pct - 12.5).abs() < 1e-3, "{report:?}");
    let audible = analysis::thd_n(&out, period, rate, bin);
    assert!(
        audible < 1e-6,
        "nothing of it is in 20 Hz – 20 kHz: {audible:e}"
    );
    // With the product inside the band the two agree.
    let bin = period.bin_near(4_000.0);
    let stimulus = Excitation::sine(period, bin, 0.5);
    let out: Vec<f64> = (0..n)
        .map(|i| {
            let x = stimulus.at(i as f64 / rate) as f32;
            f64::from(x + 0.5 * x * x)
        })
        .collect();
    let narrow: Vec<f32> = out.iter().map(|&v| v as f32).collect();
    let report = analyze(
        &narrow,
        &ToneAnalysis {
            input: Sine {
                frequency_hz: period.hz(bin),
                amplitude: 0.5,
                sample_rate: rate,
            },
            max_harmonic_hz: rate,
        },
    );
    let audible = analysis::thd_n(&out, period, rate, bin);
    let apart = amplitude_ratio_db(report.thdn_pct / 100.0, audible).abs();
    assert!(apart < 1e-4, "{apart:e} dB");
}

#[test]
fn the_suite_reads_the_audible_aliasing_classify_reads() {
    // A hard clipper folds plenty. The two tones are not the same bin
    // (no window is both a power of two and a whole period), so the
    // folds land differently: the figures agree to about a dB (1.2 dB
    // at worst over three times this material), not exactly.
    let mut random = Random(23);
    let mut worst = 0.0f64;
    for _ in 0..8 {
        let shaper = Shaper::seeded(&mut random, 1);
        let amplitude = 0.4 + 0.5 * random.next();
        for rate in [44_100.0, 48_000.0] {
            for hz in [1_000.0, 4_000.0, 7_000.0] {
                let window = 8192;
                let bin = ((hz * window as f64 / rate).round() as usize) | 1;
                let tone = ToneWindow {
                    bin,
                    window,
                    sample_rate: rate,
                    amplitude,
                    warmup_windows: 0,
                };
                let point = classify(&tone.capture(|x: f32| shaper.tick(x)), bin, rate);
                let period = Period::units(30);
                let suite_bin = period.bin_near(hz) | 1;
                let stimulus = Excitation::sine(period, suite_bin, amplitude);
                let n = period.samples(rate);
                let out: Vec<f64> = (0..n)
                    .map(|i| f64::from(shaper.tick(stimulus.at(i as f64 / rate) as f32)))
                    .collect();
                let suite = 20.0 * analysis::aliasing(&out, period, rate, suite_bin).log10();
                worst = worst.max((suite - point.audible_db).abs());
            }
        }
    }
    eprintln!("audible aliasing, classify against the suite: worst {worst:.3} dB");
    assert!(worst < 2.0, "{worst} dB");
}
