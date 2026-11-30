//! **Normalize** — the impulse response's final gain.

use crate::level;

/// How the response is scaled after trimming.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Normalize {
    /// Keep the measured gain: a unity-gain device gives a response
    /// whose spectrum is near 0 dB (the default; the true level).
    None,
    /// Scale so the largest sample across channels is this, dBFS.
    Peak { dbfs: f64 },
    /// Scale so the response's power gain on white noise (its energy,
    /// `Σh²`, the loudest channel) is this, dB: a broadband loudness
    /// match, so swapping responses keeps the level.
    Loudness { db: f64 },
}

impl Normalize {
    pub(super) fn validate(&self) -> Result<(), String> {
        let v = match *self {
            Self::None => 0.0,
            Self::Peak { dbfs } => dbfs,
            Self::Loudness { db } => db,
        };
        if v.is_finite() {
            Ok(())
        } else {
            Err("normalize: the target must be finite".into())
        }
    }

    /// Scale `channels` in place; returns the gain applied, dB.
    pub(super) fn apply(&self, channels: &mut [Vec<f32>]) -> f64 {
        let gain_db = match *self {
            Self::None => 0.0,
            Self::Peak { dbfs } => {
                let p = channels
                    .iter()
                    .map(|c| level::peak(c))
                    .fold(0.0f32, f32::max);
                dbfs - level::power_db(f64::from(p) * f64::from(p))
            }
            Self::Loudness { db } => {
                let e = channels
                    .iter()
                    .map(|c| c.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>())
                    .fold(0.0f64, f64::max);
                db - level::power_db(e)
            }
        };
        if gain_db != 0.0 {
            let g = level::amplitude(gain_db) as f32;
            channels.iter_mut().flatten().for_each(|v| *v *= g);
        }
        gain_db
    }
}
