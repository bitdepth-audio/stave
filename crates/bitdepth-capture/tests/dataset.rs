//! The capture folder round-trips exactly, and invalid captures are
//! never written.

use std::path::PathBuf;

use bitdepth_capture::dataset::{Channels, VERSION};
use bitdepth_capture::{
    read_capture, write_capture, Capture, Kind, Manifest, Quality, Role, Segment,
};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bitdepth-capture-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn capture(kind: Kind, out_channels: usize) -> Capture {
    let len = 4_800;
    let input: Vec<f32> = (0..len).map(|i| ((i as f32) * 0.01).sin() * 0.5).collect();
    let output: Vec<Vec<f32>> = (0..out_channels)
        .map(|c| {
            input
                .iter()
                .map(|v| (v * (2.0 + c as f32)).tanh())
                .collect()
        })
        .collect();
    Capture {
        manifest: Manifest {
            version: VERSION,
            kind,
            sample_rate: 48_000,
            device: "Test Box".into(),
            signal: match kind {
                Kind::Device => "bitdepth-capture-v1",
                Kind::Ir => "ess-v1",
            }
            .into(),
            send_level_dbfs: -12.0,
            round_trip_frames: 123,
            channels: Channels {
                input: 1,
                output: out_channels as u16,
            },
            segments: vec![
                Segment {
                    name: "sweeps".into(),
                    start: 0,
                    len: 4_000,
                    role: Role::Train,
                },
                Segment {
                    name: "validation".into(),
                    start: 4_000,
                    len: 800,
                    role: Role::Validation,
                },
            ],
            quality: Quality {
                noise_floor_dbfs: -96.0,
                repeat_esr: 0.001,
                clipped: false,
                drift_ppm: 0.0,
            },
        },
        input,
        output,
        ir: match kind {
            Kind::Ir => Some(vec![vec![1.0, 0.5, 0.25, 0.125]; 2]),
            Kind::Device => None,
        },
    }
}

#[test]
fn device_capture_round_trips() {
    let dir = scratch("device");
    let c = capture(Kind::Device, 1);
    write_capture(&dir, &c).unwrap();
    assert_eq!(read_capture(&dir).unwrap(), c);
    let json = std::fs::read_to_string(dir.join("capture.json")).unwrap();
    for key in [
        "\"version\": 1",
        "\"kind\": \"device\"",
        "\"in\": 1",
        "\"out\": 1",
        "\"role\": \"validation\"",
        "\"noise_floor_dbfs\"",
    ] {
        assert!(json.contains(key), "{key} missing from {json}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stereo_ir_capture_round_trips() {
    let dir = scratch("ir");
    let c = capture(Kind::Ir, 2);
    write_capture(&dir, &c).unwrap();
    assert!(dir.join("ir.wav").exists());
    assert_eq!(read_capture(&dir).unwrap(), c);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_captures_are_not_written() {
    let dir = scratch("invalid");
    let mut c = capture(Kind::Device, 1);
    c.output[0].pop();
    assert!(write_capture(&dir, &c).unwrap_err().contains("length"));
    assert!(!dir.exists());

    let mut c = capture(Kind::Ir, 1);
    c.ir = None;
    assert!(write_capture(&dir, &c).is_err());
    let mut c = capture(Kind::Device, 1);
    c.manifest.signal = "ess-v1".into();
    assert!(write_capture(&dir, &c).is_err());
    let mut c = capture(Kind::Device, 1);
    c.manifest.segments[1].len = 10_000;
    assert!(write_capture(&dir, &c).is_err());
    let mut c = capture(Kind::Device, 1);
    c.manifest.quality.noise_floor_dbfs = f64::NEG_INFINITY;
    assert!(write_capture(&dir, &c).is_err());
    assert!(!dir.exists());
}

#[test]
fn a_tampered_folder_is_refused_on_read() {
    let dir = scratch("tampered");
    write_capture(&dir, &capture(Kind::Device, 1)).unwrap();
    let path = dir.join("capture.json");
    let json = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"version\": 1", "\"version\": 2");
    std::fs::write(&path, json).unwrap();
    assert!(read_capture(&dir).unwrap_err().contains("version"));
    let _ = std::fs::remove_dir_all(&dir);
}
