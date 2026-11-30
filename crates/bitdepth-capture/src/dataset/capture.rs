//! **Capture** — one capture folder in memory, and the checks it must
//! pass before it is written or after it is read.

use super::manifest::{Channels, Kind, Manifest, Quality, VERSION};
use crate::{align, device, ir};

/// A capture folder's contents.
#[derive(Clone, Debug, PartialEq)]
pub struct Capture {
    pub manifest: Manifest,
    /// `input.wav`: exactly what was sent (mono).
    pub input: Vec<f32>,
    /// `output.wav`: the return, latency removed, `input`'s length, one
    /// `Vec` per channel.
    pub output: Vec<Vec<f32>>,
    /// `ir.wav` (kind `ir` only): the impulse response, mono or stereo.
    pub ir: Option<Vec<Vec<f32>>>,
}

impl Capture {
    /// A device capture from its analysis.
    pub fn device(name: &str, plan: &device::Plan, result: device::DeviceResult) -> Self {
        Self {
            manifest: Manifest {
                version: VERSION,
                kind: Kind::Device,
                sample_rate: plan.sample_rate(),
                device: name.to_string(),
                signal: device::SIGNAL_ID.to_string(),
                send_level_dbfs: plan.send_level_dbfs(),
                round_trip_frames: result.latency_frames,
                channels: Channels {
                    input: 1,
                    output: result.output.len() as u16,
                },
                segments: plan.segments(),
                quality: result.quality,
            },
            input: plan.signal(),
            output: result.output,
            ir: None,
        }
    }

    /// An impulse-response capture from its analysis and the raw
    /// recording it came from. The recording is aligned at the onset;
    /// frames it lacks at the very end (at most the onset's worth, all in
    /// the last tail, after the response has decayed into the noise) are
    /// zero.
    pub fn ir(
        name: &str,
        plan: &ir::Plan,
        recorded: &[Vec<f32>],
        result: ir::IrResult,
    ) -> Result<Self, String> {
        let len = plan.len();
        let onset = result.onset_frames;
        let padded: Vec<Vec<f32>> = recorded
            .iter()
            .map(|c| {
                let mut c = c.clone();
                if c.len() >= len {
                    c.resize(c.len().max(onset + len), 0.0);
                }
                c
            })
            .collect();
        let output = align::shift(&padded, onset, len)?;
        Ok(Self {
            manifest: Manifest {
                version: VERSION,
                kind: Kind::Ir,
                sample_rate: plan.sample_rate(),
                device: name.to_string(),
                signal: ir::SIGNAL_ID.to_string(),
                send_level_dbfs: plan.options().level_dbfs,
                round_trip_frames: onset,
                channels: Channels {
                    input: 1,
                    output: output.len() as u16,
                },
                segments: plan.segments(),
                quality: Quality {
                    noise_floor_dbfs: result.noise_floor_dbfs,
                    repeat_esr: result.repeat_esr,
                    clipped: result.clipped,
                    drift_ppm: result.drift_ppm,
                },
            },
            input: plan.signal(),
            output,
            ir: Some(result.ir),
        })
    }

    /// Every rule of the format; the first broken one is the error.
    pub fn validate(&self) -> Result<(), String> {
        let m = &self.manifest;
        let fail = |why: String| Err(format!("capture: {why}"));
        if m.version != VERSION {
            return fail(format!(
                "version {} (this reads version {VERSION})",
                m.version
            ));
        }
        if m.sample_rate == 0 {
            return fail("sample_rate is 0".into());
        }
        if m.device.trim().is_empty() {
            return fail("device name is empty".into());
        }
        let expected = match m.kind {
            Kind::Device => device::SIGNAL_ID,
            Kind::Ir => ir::SIGNAL_ID,
        };
        if m.signal != expected {
            return fail(format!(
                "signal {:?} for kind {:?} (expected {expected:?})",
                m.signal, m.kind
            ));
        }
        let q = &m.quality;
        if ![
            m.send_level_dbfs,
            q.noise_floor_dbfs,
            q.repeat_esr,
            q.drift_ppm,
        ]
        .iter()
        .all(|v| v.is_finite())
        {
            return fail("a level or quality number is not finite".into());
        }
        if m.channels.input != 1 {
            return fail(format!(
                "channels.in is {} (input is mono)",
                m.channels.input
            ));
        }
        if self.input.is_empty() {
            return fail("input is empty".into());
        }
        if self.output.is_empty() || self.output.len() != usize::from(m.channels.output) {
            return fail(format!(
                "channels.out is {} but output has {} channels",
                m.channels.output,
                self.output.len()
            ));
        }
        if self.output.iter().any(|c| c.len() != self.input.len()) {
            return fail("output is not input's length (it must be aligned and cut to it)".into());
        }
        if let Some(s) = m
            .segments
            .iter()
            .find(|s| s.start + s.len > self.input.len())
        {
            return fail(format!("segment {:?} runs past the signal's end", s.name));
        }
        match (m.kind, &self.ir) {
            (Kind::Ir, None) => return fail("kind ir without an ir".into()),
            (Kind::Device, Some(_)) => return fail("kind device with an ir".into()),
            (Kind::Ir, Some(ir)) => {
                if !(1..=2).contains(&ir.len())
                    || ir[0].is_empty()
                    || ir.iter().any(|c| c.len() != ir[0].len())
                {
                    return fail("ir must be one or two non-empty channels of equal length".into());
                }
            }
            (Kind::Device, None) => {}
        }
        let all = self
            .output
            .iter()
            .chain(self.ir.iter().flatten())
            .flatten()
            .chain(&self.input);
        if all.into_iter().any(|v| !v.is_finite()) {
            return fail("audio contains NaN or infinite samples".into());
        }
        Ok(())
    }
}
