//! A host-pass case: what every host plays through one plugin, generated
//! from the plugin's own metadata so no one writes one by hand. Its
//! stimulus (a log sweep plus pink noise for an effect, a fixed note
//! schedule for an instrument), its rate and block, one parameter moved
//! as a ramp of block-held values, and the null budget the host's bounce
//! is held to.
//!
//! The ramp is held per block (a step at each block start) so a host
//! that plays it at the same block size delivers the same values at the
//! same frames as the reference: the strict budget is reachable. Each
//! point carries the value in the param's units (what the reference
//! sets) and its normalized position (what a DAW's envelope holds).
//! Each value sits on a grid a host stores exactly ([`HOST_GRID`]), so a
//! host that saves the envelope and reads it back plays the same values.

use serde::{Deserialize, Serialize};
use stave_host::instance::{Instance, Tail};
use stave_host::note::Note;
use stave_host::param::Param;
use stave_measure::signal::{db_to_amp, LogSweep, Noise, Signal};

/// The case file's version; a reader refuses another.
pub const SCHEMA: u32 = 1;
pub const RATE: f64 = 48_000.0;
pub const BLOCK: usize = 512;
pub const SECONDS: f64 = 4.0;
/// The sweep's and the noise's levels (they sum to about −16 dBFS peak).
pub const SWEEP_DBFS: f64 = -18.0;
pub const NOISE_DBFS: f64 = -30.0;
pub const NOISE_SEED: u64 = 0x5eed_0fc0_ffee;
/// Longest tail a bounce is asked to hold, seconds (an infinite tail, a
/// long reverb, is cut here).
pub const MAX_TAIL_S: f64 = 4.0;

/// The ramp's values are multiples of this (1/256 of the param's unit):
/// exact in an f32 (below 65536) and written in at most 8 decimals, as
/// REAPER saves an envelope point (`PT 0.01066667 0.49933333`). An
/// arbitrary value comes back from a saved project up to 5e-9 off, and a
/// plugin with regenerating feedback (Smear's resonator field) grows that
/// last bit to a residual 50 dB under the reference.
pub const HOST_GRID: f64 = 256.0;

/// The null a bounce must reach against the reference.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "null", rename_all = "snake_case")]
pub enum Budget {
    /// The residual's peak, dBFS: a deterministic plugin nulls to here.
    Strict { peak_dbfs: f64 },
    /// The residual's RMS relative to the reference's, dB: for plugins
    /// that declare non-determinism (seeded randomness, oversampling phase).
    Relative { residual_db: f64 },
}

impl Default for Budget {
    fn default() -> Self {
        Self::Strict { peak_dbfs: -90.0 }
    }
}

impl Budget {
    /// `strict[:DBFS]` or `relative[:DB]`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let (kind, value) = s.split_once(':').map_or((s, None), |(k, v)| (k, Some(v)));
        let value = value
            .map(|v| {
                v.trim()
                    .parse::<f64>()
                    .map_err(|_| format!("budget: '{v}' is not a number"))
            })
            .transpose()?;
        match kind.trim() {
            "strict" => Ok(Self::Strict {
                peak_dbfs: value.unwrap_or(-90.0),
            }),
            "relative" => Ok(Self::Relative {
                residual_db: value.unwrap_or(-60.0),
            }),
            other => Err(format!(
                "budget: '{other}' is not strict[:DBFS] or relative[:DB]"
            )),
        }
    }
}

/// One held value of the ramp, from `frame` until the next point.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub frame: u64,
    /// In the param's own units.
    pub value: f64,
    /// The plugin's normalized position for `value` (its taper).
    pub normalized: f64,
}

/// The one automated param.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Automation {
    pub param: String,
    pub id: u32,
    pub points: Vec<Point>,
}

impl Automation {
    /// The value held at `frame` (the last point at or before it).
    pub fn value_at(&self, frame: u64) -> Option<f64> {
        let i = self.points.partition_point(|p| p.frame <= frame);
        i.checked_sub(1).map(|i| self.points[i].value)
    }
}

/// A note of the instrument schedule, seconds.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseNote {
    pub key: i16,
    pub velocity: f64,
    pub on_s: f64,
    pub off_s: f64,
}

impl From<CaseNote> for Note {
    fn from(n: CaseNote) -> Self {
        Self {
            key: n.key,
            velocity: n.velocity,
            on_s: n.on_s,
            off_s: n.off_s,
        }
    }
}

/// One plugin's case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Case {
    pub schema: u32,
    /// The plugin's name, as it reports it.
    pub plugin: String,
    pub sample_rate: f64,
    pub block: usize,
    pub inputs: usize,
    pub outputs: usize,
    /// Reported latency, frames: where the comparison looks for the
    /// bounce's alignment.
    pub latency: u32,
    /// The stimulus (or the notes) plays for this long…
    pub seconds: f64,
    /// …then silence for this long, so the tail is compared too.
    pub tail_seconds: f64,
    /// Effects: the sweep and noise levels, dBFS (absent for an instrument).
    pub stimulus: Option<Stimulus>,
    /// Instruments: the note schedule (empty for an effect).
    pub notes: Vec<CaseNote>,
    pub automation: Option<Automation>,
    pub budget: Budget,
}

/// An effect's input: a log sweep 20 Hz–20 kHz plus pink noise, both
/// for `Case::seconds`.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stimulus {
    pub sweep_dbfs: f64,
    pub noise_dbfs: f64,
    pub seed: u64,
}

impl Case {
    /// Every frame the reference and a bounce hold: the stimulus and the tail.
    pub fn frames(&self) -> u64 {
        ((self.seconds + self.tail_seconds) * self.sample_rate).round() as u64
    }

    /// The stimulus's frames.
    pub fn stimulus_frames(&self) -> u64 {
        (self.seconds * self.sample_rate).round() as u64
    }

    /// The input channels for the whole case (`Case::frames` each), or
    /// none for an instrument.
    pub fn input(&self) -> Vec<Vec<f32>> {
        let Some(s) = self.stimulus else {
            return vec![Vec::new(); self.inputs];
        };
        let (n, total) = (self.stimulus_frames(), self.frames() as usize);
        let sweep = LogSweep {
            start_hz: 20.0,
            end_hz: 20_000.0,
            seconds: self.seconds,
            amplitude: db_to_amp(s.sweep_dbfs),
            sample_rate: self.sample_rate,
        };
        (0..self.inputs)
            .map(|c| {
                let mut pink = Pink::new(Noise {
                    seed: s.seed,
                    amplitude: db_to_amp(s.noise_dbfs) as f32,
                });
                let mut ch = vec![0.0f32; total];
                for (f, x) in ch.iter_mut().enumerate().take(n as usize) {
                    *x = sweep.at(c, f as u64) + pink.next(c, f as u64);
                }
                ch
            })
            .collect()
    }
}

/// Paul Kellet's pink filter over deterministic white noise, per channel.
struct Pink {
    white: Noise,
    b: [f32; 7],
}

impl Pink {
    fn new(white: Noise) -> Self {
        Self { white, b: [0.0; 7] }
    }

    fn next(&mut self, channel: usize, frame: u64) -> f32 {
        let w = self.white.at(channel, frame);
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + w * 0.055_517_9;
        b[1] = 0.99332 * b[1] + w * 0.075_075_9;
        b[2] = 0.96900 * b[2] + w * 0.153_852;
        b[3] = 0.86650 * b[3] + w * 0.310_485_6;
        b[4] = 0.55000 * b[4] + w * 0.532_952_2;
        b[5] = -0.7616 * b[5] - w * 0.016_898;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115_926;
        out * 0.11
    }
}

/// The instrument schedule, spread over `seconds`: a low note, a triad,
/// a high note at full velocity. Velocities are MIDI's (k/127), as a DAW
/// sends them, so the reference plays exactly what a host plays.
pub fn notes(seconds: f64) -> Vec<CaseNote> {
    let at = |fraction: f64| (fraction * seconds * 1000.0).round() / 1000.0;
    let note = |key, velocity: u8, on, off| CaseNote {
        key,
        velocity: f64::from(velocity) / 127.0,
        on_s: at(on),
        off_s: at(off),
    };
    vec![
        note(48, 102, 0.0, 0.25),
        note(60, 76, 0.25, 0.625),
        note(64, 76, 0.25, 0.625),
        note(67, 76, 0.25, 0.625),
        note(72, 127, 0.625, 0.875),
    ]
}

/// The param a case automates: the first, in the plugin's order, that a
/// host may automate and that moves continuously (not read-only, a
/// program, bypass, hidden or stepped).
pub fn automatable(params: &[Param]) -> Option<&Param> {
    params.iter().find(|p| {
        !p.read_only
            && !p.program
            && !p.flags.bypass
            && !p.flags.non_automatable
            && !p.flags.hidden
            && p.step_count == 0
            && p.max > p.min
    })
}

/// Generate a plugin's case from what it reports. `param` names the
/// param to automate instead of [`automatable`]'s choice. The instance's
/// automated param is moved to read each point's normalized position,
/// so use one opened for this alone.
pub fn generate(
    inst: &mut dyn Instance,
    plugin: String,
    param: Option<&str>,
    budget: Budget,
) -> Result<Case, String> {
    let layout = inst.layout();
    let latency = inst.latency();
    let tail_s = match inst.tail() {
        Tail::Samples(n) => (f64::from(n) / layout.sample_rate).min(MAX_TAIL_S),
        Tail::Infinite => MAX_TAIL_S,
    };
    // The tail, the latency and a quarter second, to the millisecond.
    let tail_seconds =
        ((tail_s + f64::from(latency) / layout.sample_rate + 0.25) * 1000.0).ceil() / 1000.0;
    let params = inst.params();
    let chosen = match param {
        Some(name) => Some(
            stave_host::param::find(&params, name)
                .ok_or_else(|| format!("param '{name}': not one of the plugin's"))?,
        ),
        None => automatable(&params),
    };
    let block = BLOCK.min(layout.max_block);
    let automation = match chosen.cloned() {
        Some(p) => Some(ramp(inst, &p, layout.sample_rate, block)?),
        None => None,
    };
    let instrument = layout.is_instrument();
    Ok(Case {
        schema: SCHEMA,
        plugin,
        sample_rate: layout.sample_rate,
        block,
        inputs: layout.inputs,
        outputs: layout.outputs,
        latency,
        seconds: SECONDS,
        tail_seconds,
        stimulus: (!instrument).then_some(Stimulus {
            sweep_dbfs: SWEEP_DBFS,
            noise_dbfs: NOISE_DBFS,
            seed: NOISE_SEED,
        }),
        notes: if instrument {
            notes(SECONDS)
        } else {
            Vec::new()
        },
        automation,
        budget,
    })
}

/// A linear ramp over the stimulus, held per block, from the param's
/// default halfway towards its farther end (a full sweep to an extreme
/// can run a feedback param away). The instance is left at the default.
fn ramp(inst: &mut dyn Instance, p: &Param, rate: f64, block: usize) -> Result<Automation, String> {
    let far = if p.default - p.min >= p.max - p.default {
        p.min
    } else {
        p.max
    };
    let to = p.default + 0.5 * (far - p.default);
    let frames = (SECONDS * rate).round() as u64;
    let block = block as u64;
    let mut points = Vec::new();
    let mut frame = 0;
    while frame < frames {
        let t = frame as f64 / frames as f64;
        let exact = p.default + t * (to - p.default);
        let value = ((exact * HOST_GRID).round() / HOST_GRID).clamp(p.min, p.max);
        inst.set_param(&p.name, value)
            .map_err(|e| format!("param '{}': {e}", p.name))?;
        let normalized = inst
            .params()
            .iter()
            .find(|q| q.id == p.id)
            .map_or(0.0, |q| q.normalized);
        points.push(Point {
            frame,
            value,
            normalized,
        });
        frame += block;
    }
    let _ = inst.set_param(&p.name, p.default);
    Ok(Automation {
        param: p.name.clone(),
        id: p.id.0,
        points,
    })
}
