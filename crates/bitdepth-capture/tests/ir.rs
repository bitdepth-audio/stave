//! Impulse-response capture through simulated hardware: a known IR with
//! latency, −80 dB noise and mild tanh distortion must come back with
//! < −40 dB error in the passband and the latency exact.

mod sim;

use bitdepth_capture::ir::{self, Normalize, Options, Plan};

const SR: f64 = 48_000.0;
const LATENCY: usize = 123;

/// Play the plan through mild (non-aliasing) tanh distortion and then
/// one IR per channel, with latency and noise; the recording is the
/// signal's length plus the latency.
fn record(plan: &Plan, irs: &[Vec<f32>], drive: f32, noise_db: f64) -> Vec<Vec<f32>> {
    let signal = plan.signal();
    let driven = sim::soft_clip_band_limited(&signal, drive, SR);
    irs.iter()
        .enumerate()
        .map(|(ch, h)| {
            let y = sim::convolve(&driven, h);
            let mut rec = sim::delay(&y, LATENCY, signal.len() + LATENCY);
            sim::add_noise(&mut rec, noise_db, 0x1000 + ch as u64);
            rec
        })
        .collect()
}

/// The known IR as the analysis lays it out: through the low cut,
/// `preroll` frames in front, as long as `len`.
fn expected(plan: &Plan, h: &[f32], preroll: usize, len: usize) -> Vec<f32> {
    let mut e = sim::delay(h, preroll, len.max(h.len() + preroll));
    plan.low_cut(&mut e);
    e
}

#[test]
fn cab_ir_is_recovered_with_exact_latency() {
    let options = Options {
        round_trip_frames: 100,
        ..Options::default()
    };
    let plan = Plan::new(SR as u32, options).unwrap();
    let h = sim::cab_ir(SR);
    let rec = record(&plan, std::slice::from_ref(&h), 0.6, -80.0);
    let r = ir::analyze(&plan, &rec).unwrap();

    assert_eq!(r.onset_frames, LATENCY, "onset");
    assert_eq!(
        r.latency_frames,
        LATENCY as i64 - 100,
        "latency past the round trip"
    );
    assert_eq!(r.ir.len(), 1);
    let (lo, hi) = plan.flat_band();
    let err = sim::spectral_error_db(
        &r.ir[0],
        &expected(&plan, &h, r.preroll_frames, r.ir[0].len()),
        lo,
        hi,
        SR,
    );
    println!(
        "cab: error {err:.1} dB, preroll {}, floor {:.1} dBFS, peak SNR {:.1} dB, harmonics {:?}, esr {:.2e}, len {}",
        r.preroll_frames,
        r.noise_floor_dbfs,
        r.peak_snr_db,
        r.harmonics_db,
        r.repeat_esr,
        r.ir[0].len()
    );
    assert!(err < -40.0, "passband error {err:.1} dB");
    assert!(r.peak_snr_db > 60.0, "peak SNR {:.1}", r.peak_snr_db);
    assert_eq!(r.passes_used, vec![1, 2, 3]);
    assert!(r.drift_ppm.abs() < 0.5, "drift {}", r.drift_ppm);
    assert!(!r.clipped);
    // tanh is odd: the 3rd harmonic stands above the (absent) 2nd.
    assert!(
        r.harmonics_db[1] > r.harmonics_db[0] + 6.0,
        "harmonics {:?}",
        r.harmonics_db
    );
    assert!(r.harmonics_db[1] < -40.0, "harmonics {:?}", r.harmonics_db);
    assert!(r.repeat_esr < 1e-3, "esr {}", r.repeat_esr);
}

#[test]
fn reverb_ir_is_recovered_and_trimmed_at_the_noise_floor() {
    let plan = Plan::new(SR as u32, Options::default()).unwrap();
    let h = sim::reverb_ir(SR, 0.8, 1.6);
    let rec = record(&plan, std::slice::from_ref(&h), 0.6, -80.0);
    let r = ir::analyze(&plan, &rec).unwrap();

    assert_eq!(r.onset_frames, LATENCY);
    let (lo, hi) = plan.flat_band();
    let err = sim::spectral_error_db(
        &r.ir[0],
        &expected(&plan, &h, r.preroll_frames, r.ir[0].len()),
        lo,
        hi,
        SR,
    );
    let seconds = r.ir[0].len() as f64 / SR;
    println!(
        "reverb: error {err:.1} dB, kept {seconds:.2} s, floor {:.1} dBFS, peak SNR {:.1} dB",
        r.noise_floor_dbfs, r.peak_snr_db
    );
    assert!(err < -40.0, "passband error {err:.1} dB");
    // The decay meets the floor well before the 4 s window ends.
    assert!(seconds > 0.4 && seconds < 2.0, "kept {seconds:.2} s");
}

#[test]
fn stereo_return_keeps_inter_channel_timing() {
    let options = Options {
        sweep_seconds: 3.0,
        tail_seconds: 1.0,
        ..Options::default()
    };
    let plan = Plan::new(SR as u32, options).unwrap();
    let left = sim::cab_ir(SR);
    let right = sim::delay(&left, 5, left.len() + 5);
    let rec = record(&plan, &[left, right], 0.6, -80.0);
    let r = ir::analyze(&plan, &rec).unwrap();
    assert_eq!(r.ir.len(), 2);
    assert_eq!(r.onset_frames, LATENCY);
    let peak_at = |c: &[f32]| {
        (0..c.len())
            .max_by(|&a, &b| c[a].abs().total_cmp(&c[b].abs()))
            .unwrap()
    };
    assert_eq!(peak_at(&r.ir[0]), r.preroll_frames);
    assert_eq!(peak_at(&r.ir[1]), r.preroll_frames + 5);
}

#[test]
fn averaging_more_passes_lowers_the_noise_floor() {
    let floor = |repetitions| {
        let options = Options {
            sweep_seconds: 2.0,
            tail_seconds: 1.0,
            repetitions,
            ..Options::default()
        };
        let plan = Plan::new(SR as u32, options).unwrap();
        let rec = record(&plan, &[sim::cab_ir(SR)], 0.6, -70.0);
        ir::analyze(&plan, &rec).unwrap().noise_floor_dbfs
    };
    let (two, eight) = (floor(2), floor(8));
    let gain = two - eight;
    println!("noise floor: 2 passes {two:.1} dBFS, 8 passes {eight:.1} dBFS, gain {gain:.1} dB (ideal 6.0)");
    assert!((gain - 6.0).abs() < 1.5, "averaging gain {gain:.1} dB");
}

#[test]
fn normalisation_hits_its_targets() {
    let mk = |normalize| {
        let options = Options {
            sweep_seconds: 2.0,
            tail_seconds: 1.0,
            normalize,
            ..Options::default()
        };
        let plan = Plan::new(SR as u32, options).unwrap();
        let rec = record(&plan, &[sim::cab_ir(SR)], 1.0, -80.0);
        ir::analyze(&plan, &rec).unwrap()
    };
    let peak = mk(Normalize::Peak { dbfs: -1.0 });
    let p = peak.ir[0].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!((20.0 * f64::from(p).log10() + 1.0).abs() < 1e-3);
    let loud = mk(Normalize::Loudness { db: -20.0 });
    let e: f64 = loud.ir[0].iter().map(|&v| f64::from(v).powi(2)).sum();
    assert!((10.0 * e.log10() + 20.0).abs() < 1e-3);
}

#[test]
fn clock_drift_between_passes_is_refused() {
    let options = Options {
        sweep_seconds: 3.0,
        tail_seconds: 1.0,
        ..Options::default()
    };
    let plan = Plan::new(SR as u32, options).unwrap();
    let rec = record(&plan, &[sim::cab_ir(SR)], 0.6, -80.0);
    let drifted = sim::drift(&rec[0], 50.0);
    let err = ir::analyze(&plan, &[drifted]).unwrap_err();
    println!("{err}");
    assert!(err.contains("clock drift") && err.contains("ppm"), "{err}");
}

#[test]
fn a_silent_return_is_refused() {
    let options = Options {
        sweep_seconds: 1.0,
        tail_seconds: 0.5,
        ..Options::default()
    };
    let plan = Plan::new(SR as u32, options).unwrap();
    let mut rec = vec![0.0f32; plan.len()];
    sim::add_noise(&mut rec, -60.0, 3);
    let err = ir::analyze(&plan, &[rec]).unwrap_err();
    assert!(err.contains("no response"), "{err}");
    assert!(ir::analyze(&plan, &[vec![0.0; 10]]).is_err());
    assert!(Plan::new(
        48_000,
        Options {
            end_hz: 30_000.0,
            ..Options::default()
        }
    )
    .is_err());
}
