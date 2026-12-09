//! Finishing an export: measure the mixdown, normalize and write the
//! files. Main is always rendered (its loudness is reported and drives
//! normalization) and written when asked for. Everything streams from
//! the render's spools, so an export's memory does not grow with its
//! length or its stem count.

use std::path::{Path, PathBuf};

use super::job::Outcome;
use super::loudness::{Loudness, Meter};
use super::options::{Normalize, Options};
use super::spool::Take;

/// Normalization target, dBTP.
const TARGET_DBTP: f64 = -1.0;

/// An export's renders: the mixdown and each stem with its track's name.
pub struct Mixdown {
    pub main: Take,
    pub stems: Vec<(String, Take)>,
}

/// A name safe as a file name.
fn clean(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '\0') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() {
        "Untitled".into()
    } else {
        s
    }
}

/// Write `mix` into `folder` (made if missing) as `<project>.wav` and
/// `<project> - <track>.wav`, at `rate`.
pub fn deliver(
    mix: Mixdown,
    o: &Options,
    folder: &Path,
    project: &str,
    rate: f64,
) -> Result<Outcome, String> {
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("could not make {}: {e}", folder.display()))?;
    let mut meter = Meter::new(2, rate);
    mix.main.read(|l, r| {
        meter.add(&[l, r]);
        Ok(())
    })?;
    let mut loud = meter.finish();
    let mut gain = 1.0f32;
    if o.normalize == Normalize::TruePeak && loud.true_peak.is_finite() {
        let db = TARGET_DBTP - loud.true_peak;
        gain = 10f64.powf(db / 20.0) as f32;
        loud = Loudness {
            integrated: loud.integrated + db,
            true_peak: TARGET_DBTP,
        };
    }
    let project = clean(project);
    let mut files: Vec<PathBuf> = Vec::new();
    if o.main {
        let p = folder.join(format!("{project}.wav"));
        mix.main.write_wav(&p, rate as u32, o.format, gain)?;
        files.push(p);
    }
    for (name, rec) in &mix.stems {
        let base = format!("{project} - {}", clean(name));
        // Two tracks of one name get numbered files.
        let p = (1..)
            .map(|n| {
                if n == 1 {
                    folder.join(format!("{base}.wav"))
                } else {
                    folder.join(format!("{base} {n}.wav"))
                }
            })
            .find(|p| !files.contains(p))
            .unwrap_or_default();
        rec.write_wav(&p, rate as u32, o.format, gain)?;
        files.push(p);
    }
    Ok(Outcome {
        files,
        loudness: Some(loud),
    })
}

/// An outcome as the API reports it (silence measures as null).
pub fn outcome_json(o: &Outcome) -> serde_json::Value {
    let finite = |v: f64| v.is_finite().then_some((v * 100.0).round() / 100.0);
    serde_json::json!({
        "files": o.files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "loudness": o.loudness.map(|l| serde_json::json!({ "integrated_lufs": finite(l.integrated), "true_peak_dbtp": finite(l.true_peak) })),
    })
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{PI, TAU};

    use stave_measure::loudness::{LevelMeasure, TruePeak};

    use super::*;

    /// 2400 samples of `wave` (a function of the sample position), faded
    /// in and out so its edges add no overshoot of their own.
    fn faded(wave: impl Fn(f64) -> f64) -> Vec<f32> {
        (0..2_400)
            .map(|i| {
                let t = f64::from(i);
                let edge = (t.min(2_399.0 - t) / 600.0).min(1.0);
                ((0.5 - 0.5 * (PI * edge).cos()) * wave(t)) as f32
            })
            .collect()
    }

    /// A tone at `frequency` (cycles per sample) with a crest `offset` of
    /// the way from one sample to the next.
    fn tone(frequency: f64, offset: f64) -> Vec<f32> {
        faded(|t| 0.8 * (TAU * frequency * (t - offset)).cos())
    }

    #[test]
    fn a_normalized_export_stays_under_its_true_peak_ceiling() {
        // Each signal's crests fall between its samples. What was written
        // is read by a reference meter, 64 points per sample from 512
        // taps (stave-measure's tests/true_peak_truth.rs holds it to the
        // continuous peak), and may sit 0.03 dB either side of the
        // ceiling: the export's own meter has 16 points per sample.
        let reference = TruePeak {
            oversampling: 64,
            half_taps: 256,
        };
        let signals = [
            ("fs/4, crest midway", tone(0.25, 0.5)),
            ("fs/4, crest a quarter of the way", tone(0.25, 0.25)),
            ("fs/3, crest 1/32 of the way", tone(1.0 / 3.0, 1.0 / 32.0)),
            ("0.4 fs, crest 1/32 of the way", tone(0.4, 1.0 / 32.0)),
            (
                "an impulse to 0.9 of Nyquist, crest midway",
                faded(|t| {
                    let u = 0.9 * PI * (t - 1_200.5);
                    0.8 * u.sin() / u
                }),
            ),
        ];
        let dir = std::env::temp_dir().join(format!("bitdepth-ceiling-{}", std::process::id()));
        let options = Options {
            normalize: Normalize::TruePeak,
            ..Options::default()
        };
        for (name, signal) in signals {
            let mix = Mixdown {
                main: Take::from_samples(&[signal.clone(), signal]),
                stems: Vec::new(),
            };
            let outcome = deliver(mix, &options, &dir, "mix", 48_000.0).unwrap();
            assert_eq!(outcome.loudness.unwrap().true_peak, TARGET_DBTP);
            let written = stave_host::wav::read(&outcome.files[0]).unwrap();
            let channels: Vec<&[f32]> = written.channels.iter().map(Vec::as_slice).collect();
            let true_peak = reference.measure(&channels, 48_000.0).unwrap();
            assert!(
                (true_peak - TARGET_DBTP).abs() <= 0.03,
                "{name}: written at {true_peak:+.3} dBTP, ceiling {TARGET_DBTP}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
