//! Finishing an export: normalize, measure the mixdown and write the
//! files. Main is always rendered (its loudness is reported and drives
//! normalization) and written when asked for.

use std::path::{Path, PathBuf};

use super::job::Outcome;
use super::loudness::Loudness;
use super::options::{Normalize, Options};
use super::wav;

/// Normalization target, dBTP.
const TARGET_DBTP: f64 = -1.0;

/// An export's renders: the mixdown and each stem with its track's name.
pub struct Mixdown {
    pub main: [Vec<f32>; 2],
    pub stems: Vec<(String, [Vec<f32>; 2])>,
}

/// A name safe as a file name.
fn clean(name: &str) -> String {
    let s: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '\0') { '-' } else { c }).collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() { "Untitled".into() } else { s }
}

/// Write `mix` into `folder` (made if missing) as `<project>.wav` and
/// `<project> - <track>.wav`, at `rate`.
pub fn deliver(mut mix: Mixdown, o: &Options, folder: &Path, project: &str, rate: f64) -> Result<Outcome, String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("could not make {}: {e}", folder.display()))?;
    let mut loud = Loudness::measure(&mix.main, rate);
    if o.normalize == Normalize::TruePeak && loud.true_peak.is_finite() {
        let db = TARGET_DBTP - loud.true_peak;
        let g = 10f64.powf(db / 20.0) as f32;
        for side in mix.main.iter_mut().chain(mix.stems.iter_mut().flat_map(|s| s.1.iter_mut())) {
            side.iter_mut().for_each(|x| *x *= g);
        }
        loud = Loudness { integrated: loud.integrated + db, true_peak: TARGET_DBTP };
    }
    let project = clean(project);
    let mut files: Vec<PathBuf> = Vec::new();
    if o.main {
        let p = folder.join(format!("{project}.wav"));
        wav::write(&p, &mix.main, rate as u32, o.format)?;
        files.push(p);
    }
    for (name, rec) in &mix.stems {
        let base = format!("{project} - {}", clean(name));
        // Two tracks of one name get numbered files.
        let p = (1..).map(|n| if n == 1 { folder.join(format!("{base}.wav")) } else { folder.join(format!("{base} {n}.wav")) }).find(|p| !files.contains(p)).unwrap_or_default();
        wav::write(&p, rec, rate as u32, o.format)?;
        files.push(p);
    }
    Ok(Outcome { files, loudness: Some(loud) })
}

/// An outcome as the API reports it (silence measures as null).
pub fn outcome_json(o: &Outcome) -> serde_json::Value {
    let finite = |v: f64| v.is_finite().then_some((v * 100.0).round() / 100.0);
    serde_json::json!({
        "files": o.files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "loudness": o.loudness.map(|l| serde_json::json!({ "integrated_lufs": finite(l.integrated), "true_peak_dbtp": finite(l.true_peak) })),
    })
}
