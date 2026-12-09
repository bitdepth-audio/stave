use super::*;
use crate::units::{Db, Hz};

/// RMS gain in dB of `f` on a settled sine at `hz`.
fn tone_db(f: &mut impl FnMut(f32) -> f32, hz: f64, fs: f64) -> f64 {
    let n = fs as usize / 2;
    let (mut acc_in, mut acc_out) = (0.0f64, 0.0f64);
    for i in 0..2 * n {
        let x = (core::f64::consts::TAU * hz * i as f64 / fs).sin() as f32;
        let y = f(x);
        if i >= n {
            acc_in += f64::from(x) * f64::from(x);
            acc_out += f64::from(y) * f64::from(y);
        }
    }
    10.0 * (acc_out / acc_in).log10()
}

/// |H(e^{jω})| in dB of `[b0, b1, b2] / [a0, a1, a2]`.
fn cookbook_db(b: [f64; 3], a: [f64; 3], hz: f64, fs: f64) -> f64 {
    let w = core::f64::consts::TAU * hz / fs;
    let eval = |c: [f64; 3]| {
        let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
        let im = -(c[1] * w.sin() + c[2] * (2.0 * w).sin());
        (re * re + im * im).sqrt()
    };
    20.0 * (eval(b) / eval(a)).log10()
}

#[test]
fn lowpass_and_peak_match_the_cookbook() {
    // Bristow-Johnson's formulas written out here, independently of the
    // section's own design code, and a tone measured through `tick`:
    // within 0.01 dB from 50 Hz to 16 kHz.
    let fs = 48_000.0;
    let (f0, q, db) = (1_200.0f64, 0.9f64, 6.0f64);
    let w0 = core::f64::consts::TAU * f0 / fs;
    let (cw, alpha) = (w0.cos(), w0.sin() / (2.0 * q));
    let lp = (
        [(1.0 - cw) / 2.0, 1.0 - cw, (1.0 - cw) / 2.0],
        [1.0 + alpha, -2.0 * cw, 1.0 - alpha],
    );
    let a = 10f64.powf(db / 40.0);
    let peak = (
        [1.0 + alpha * a, -2.0 * cw, 1.0 - alpha * a],
        [1.0 + alpha / a, -2.0 * cw, 1.0 - alpha / a],
    );
    let specs = [
        (
            FilterSpec::Lowpass {
                frequency: Hz::new(f0 as f32),
                q: q as f32,
            },
            lp,
        ),
        (
            FilterSpec::Peak {
                frequency: Hz::new(f0 as f32),
                gain: Db::new(db as f32),
                q: q as f32,
            },
            peak,
        ),
    ];
    for (spec, (b, a)) in specs {
        for hz in [50.0, 300.0, 1_000.0, 1_200.0, 2_500.0, 7_000.0, 16_000.0] {
            let mut f = Biquad::new(spec);
            f.prepare(fs as f32);
            let measured = tone_db(&mut |x| f.tick(x), hz, fs);
            let want = cookbook_db(b, a, hz, fs);
            assert!(
                (measured - want).abs() < 0.01,
                "{spec:?} at {hz} Hz: {measured:.4} dB, cookbook {want:.4}"
            );
        }
    }
}

#[test]
fn process_is_bit_identical_to_tick() {
    let spec = FilterSpec::Peak {
        frequency: Hz::new(1_200.0),
        gain: Db::new(4.5),
        q: 1.3,
    };
    let (mut single, mut blk) = (Biquad::new(spec), Biquad::new(spec));
    single.prepare(48_000.0);
    blk.prepare(48_000.0);
    let mut expected: Vec<f32> = (0..131)
        .map(|i| ((i * 73) % 41) as f32 / 20.0 - 1.0)
        .collect();
    let mut actual = expected.clone();
    for s in &mut expected {
        *s = single.tick(*s);
    }
    blk.process(&mut actual);
    assert_eq!(
        actual.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
        expected.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    );
}

/// `tick` flushes by a predicted branch and `tick_select` by a select:
/// one filter, the same bits, through full scale, a decay across the
/// denormal floor, silence and a non-number.
#[test]
fn both_flush_forms_are_one_filter() {
    for spec in [
        FilterSpec::Lowpass {
            frequency: Hz::new(1_000.0),
            q: 0.707,
        },
        FilterSpec::Highpass {
            frequency: Hz::new(5.0),
            q: 0.707,
        },
        FilterSpec::Peak {
            frequency: Hz::new(3_000.0),
            gain: Db::new(9.0),
            q: 4.0,
        },
        FilterSpec::HighShelf {
            frequency: Hz::new(2_500.0),
            gain: Db::new(-4.0),
        },
    ] {
        let (mut branch, mut select) = (Biquad::new(spec), Biquad::new(spec));
        branch.prepare(48_000.0);
        select.prepare(48_000.0);
        let mut lcg = 9u32;
        for n in 0..400_000usize {
            lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (lcg >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
            // Noise, then silence long enough for the state to fall
            // through the floor, a subnormal, a non-number, noise again.
            let x = match n / 50_000 {
                0 | 7 => noise,
                1 => 1e-18 * noise,
                5 => 1e-41,
                6 if n % 50_000 == 0 => f32::NAN,
                _ => 0.0,
            };
            let (a, b) = (branch.tick(x), select.tick_select(x));
            assert_eq!(a.to_bits(), b.to_bits(), "{spec:?}, sample {n}");
        }
    }
}
