//! **Capture folders** — the dataset format (version 1). The model
//! trainer and player read exactly this:
//!
//! ```text
//! <dir>/capture.json   the Manifest (below)
//! <dir>/input.wav      f32, exactly what was sent (mono)
//! <dir>/output.wav     f32, the hardware return, latency removed,
//!                      sample-aligned to input.wav, the same length
//! <dir>/ir.wav         kind "ir" only: the impulse response (mono or stereo f32)
//! ```
//!
//! ```json
//! { "version": 1, "kind": "device" | "ir", "sample_rate": 48000, "device": "<name>",
//!   "signal": "bitdepth-capture-v1" | "ess-v1", "send_level_dbfs": -12.0,
//!   "round_trip_frames": 123, "channels": { "in": 1, "out": 1 },
//!   "segments": [ { "name": "sweeps", "start": 0, "len": 48000,
//!                   "role": "train" | "validation" | "calibration" } ],
//!   "quality": { "noise_floor_dbfs": -96.0, "repeat_esr": 0.001,
//!                "clipped": false, "drift_ppm": 0.0 } }
//! ```
//!
//! This module is the crate's only file I/O.

mod capture;
mod folder;
mod manifest;
mod wav;

pub use capture::Capture;
pub use folder::{read_capture, write_capture};
pub use manifest::{Channels, Kind, Manifest, Quality, VERSION};
pub use wav::{read as read_wav, write as write_wav, Audio};
