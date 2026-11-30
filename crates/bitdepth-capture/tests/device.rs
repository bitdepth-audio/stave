//! Device capture through a simulated nonlinear device (gain, tanh, a
//! one-pole low-pass) with latency and noise: alignment sample-exact,
//! sane quality metrics, clipping detected, 50 ppm drift refused.

mod sim;

use bitdepth_capture::device::{self, Plan};
use bitdepth_capture::Role;

const SR: f64 = 48_000.0;
const LATENCY: usize = 257;

/// The device itself, before latency and noise.
fn device(x: &[f32], out_gain: f32) -> Vec<f32> {
    let driven: Vec<f32> = x
        .iter()
        .map(|&v| (3.0 * v).tanh() * 0.7 * out_gain)
        .collect();
    sim::one_pole(&driven, 8_000.0, SR)
}

/// The recording: the device's output late by `LATENCY`, plus noise,
/// with a second of slack after the signal.
fn record(clean: &[f32], noise_db: f64) -> Vec<f32> {
    let mut rec = sim::delay(clean, LATENCY, clean.len() + LATENCY + SR as usize);
    sim::add_noise(&mut rec, noise_db, 0xD1);
    rec
}

#[test]
fn signal_layout_is_deterministic_and_documented() {
    let plan = Plan::new(SR as u32).unwrap();
    let signal = plan.signal();
    assert_eq!(signal.len(), plan.len());
    assert_eq!(plan.len(), (197.25 * SR) as usize);
    assert_eq!(signal, plan.signal(), "two builds differ");
    let segments = plan.segments();
    let mut at = 0;
    for s in &segments {
        assert_eq!(s.start, at, "segment {} not contiguous", s.name);
        at += s.len;
    }
    assert_eq!(at, plan.len());
    let v = plan.validation_fraction();
    assert!((0.10..=0.15).contains(&v), "validation {v:.3}");
    let peak = signal.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak <= 1.0 && peak > 0.9, "peak {peak}");
    let repeat = |n: &str| plan.segment(n).unwrap().range();
    assert_eq!(signal[repeat("repeat_a")], signal[repeat("repeat_b")]);
    for s in &segments {
        let part = &signal[s.range()];
        let p = part.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let expect_sound = s.role != Role::Calibration || s.name.starts_with("blip");
        assert_eq!(p > 0.0, expect_sound, "segment {} peak {p}", s.name);
    }
    // A lower send level scales every sample.
    let quiet = Plan::new(SR as u32)
        .unwrap()
        .with_send_level(-12.0)
        .unwrap()
        .signal();
    let g = 10f32.powf(-12.0 / 20.0);
    assert!(quiet
        .iter()
        .zip(&signal)
        .all(|(q, s)| (q - s * g).abs() < 1e-6));
}

#[test]
fn alignment_is_sample_exact_and_metrics_are_sane() {
    let plan = Plan::new(SR as u32).unwrap();
    let clean = device(&plan.signal(), 1.0);
    let rec = record(&clean, -80.0);
    let r = device::analyze(&plan, &[rec]).unwrap();
    println!(
        "latency {} ({:.3}), quality {:?}, peak {:.1} dBFS",
        r.latency_frames, r.latency_exact, r.quality, r.peak_dbfs
    );
    assert_eq!(r.latency_frames, LATENCY);
    assert_eq!(r.output.len(), 1);
    assert_eq!(r.output[0].len(), plan.len());
    // Aligned output minus the clean device output is only the noise.
    let err: f64 = r.output[0]
        .iter()
        .zip(&clean)
        .map(|(&o, &c)| f64::from(o - c).powi(2))
        .sum::<f64>()
        / clean.len() as f64;
    let err_db = 10.0 * err.log10();
    assert!(
        (err_db + 80.0).abs() < 1.0,
        "residual {err_db:.1} dB (misaligned?)"
    );
    let q = r.quality;
    assert!(
        (q.noise_floor_dbfs + 80.0).abs() < 1.5,
        "noise floor {}",
        q.noise_floor_dbfs
    );
    assert!(
        q.repeat_esr > 0.0 && q.repeat_esr < 1e-4,
        "repeat esr {}",
        q.repeat_esr
    );
    assert!(!q.clipped);
    assert!(q.drift_ppm.abs() < 0.2, "drift {}", q.drift_ppm);
}

#[test]
fn clipping_on_the_return_is_detected() {
    let plan = Plan::new(SR as u32).unwrap();
    let clean: Vec<f32> = device(&plan.signal(), 1.8)
        .iter()
        .map(|v| v.clamp(-1.0, 1.0))
        .collect();
    let rec = record(&clean, -90.0);
    let rec: Vec<f32> = rec.iter().map(|v| v.clamp(-1.0, 1.0)).collect();
    let r = device::analyze(&plan, &[rec]).unwrap();
    assert!(r.quality.clipped);
    assert!(
        r.clipped_frames > 100,
        "clipped frames {}",
        r.clipped_frames
    );
    assert_eq!(r.latency_frames, LATENCY);
}

#[test]
fn fifty_ppm_drift_is_detected_and_reported() {
    let plan = Plan::new(SR as u32).unwrap();
    let clean = device(&plan.signal(), 1.0);
    let rec = sim::drift(&record(&clean, -80.0), 50.0);
    let err = device::analyze(&plan, &[rec]).unwrap_err();
    println!("{err}");
    assert!(err.contains("clock drift"), "{err}");
    let ppm: f64 = err
        .split('(')
        .nth(1)
        .and_then(|s| s.split(" ppm").next())
        .and_then(|s| s.parse().ok())
        .expect("ppm in the message");
    assert!((ppm.abs() - 50.0).abs() < 1.0, "reported {ppm} ppm");
}

#[test]
fn bad_recordings_are_refused() {
    let plan = Plan::new(SR as u32).unwrap();
    let short = vec![0.0f32; 1000];
    assert!(device::analyze(&plan, &[short]).is_err());
    let mut noise = vec![0.0f32; plan.len() + 1000];
    sim::add_noise(&mut noise, -40.0, 9);
    let err = device::analyze(&plan, &[noise]).unwrap_err();
    assert!(err.contains("not found"), "{err}");
    assert!(Plan::new(22_050).is_err());
}
