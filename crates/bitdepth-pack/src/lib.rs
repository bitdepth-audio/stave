//! Portable manifest and file validation for Bitdepth sound packs.
//! Pack work is offline and this crate is never called on the audio thread.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PackManifest {
    pub format: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub license: String,
    pub min_bloom: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub items: Vec<PackItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PackItem {
    pub path: String,
    pub kind: ItemKind,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub tempo: Option<f64>,
    pub key: Option<String>,
    pub meter: Option<String>,
    pub bars: Option<u32>,
    pub frames: u64,
    pub size: u64,
    pub sha256: String,
    pub lufs: f64,
    pub true_peak_db: f64,
    pub preview: Option<String>,
    pub provenance: Provenance,
}

#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Oneshot,
    Loop,
    Midi,
    Rack,
    Template,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Provenance {
    pub generator: String,
    pub generator_rev: String,
    pub recipe: String,
    pub seed: u64,
    #[serde(default)]
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Source {
    pub kind: SourceKind,
    pub url: Option<String>,
    pub sha256: Option<String>,
    pub license: String,
}

#[derive(Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Synth,
    Cc0,
    Pd,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError(pub String);
impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ValidationError {}

/// Read and validate a complete pack directory. Validation rejects path traversal,
/// missing or extra files, unsupported licenses, and content hash mismatches.
pub fn validate(dir: impl AsRef<Path>) -> Result<PackManifest, ValidationError> {
    let dir = dir.as_ref();
    let bytes =
        fs::read(dir.join("pack.json")).map_err(|e| ValidationError(format!("pack.json: {e}")))?;
    let manifest: PackManifest =
        serde_json::from_slice(&bytes).map_err(|e| ValidationError(format!("pack.json: {e}")))?;
    if manifest.format != 1 {
        return Err(ValidationError(format!(
            "unsupported format {}",
            manifest.format
        )));
    }
    if !manifest.id.starts_with("audio.bitdepth.pack.") || manifest.id.len() <= 19 {
        return Err(ValidationError("invalid pack id".into()));
    }
    if !valid_version(&manifest.version) || !valid_version(&manifest.min_bloom) {
        return Err(ValidationError("version fields must be semver".into()));
    }
    if manifest.license != "CC0-1.0" {
        return Err(ValidationError("pack license must be CC0-1.0".into()));
    }
    let mut listed = std::collections::BTreeSet::new();
    for item in &manifest.items {
        let rel = Path::new(&item.path);
        if rel.components().any(|c| !matches!(c, Component::Normal(_)))
            || rel.as_os_str().is_empty()
        {
            return Err(ValidationError(format!("unsafe item path: {}", item.path)));
        }
        if !listed.insert(rel.to_path_buf()) {
            return Err(ValidationError(format!(
                "duplicate item path: {}",
                item.path
            )));
        }
        if item.provenance.generator.is_empty() || item.provenance.recipe.is_empty() {
            return Err(ValidationError(format!(
                "{}: provenance is incomplete",
                item.path
            )));
        }
        if item.provenance.sources.iter().any(|s| match s.kind {
            SourceKind::Synth => false,
            SourceKind::Cc0 => s.license != "CC0-1.0",
            SourceKind::Pd => s.license != "Public-Domain",
        }) {
            return Err(ValidationError(format!(
                "{}: source license is not allowed",
                item.path
            )));
        }
        let file = dir.join(rel);
        let data = fs::read(&file).map_err(|e| ValidationError(format!("{}: {e}", item.path)))?;
        if data.len() as u64 != item.size {
            return Err(ValidationError(format!("{}: size mismatch", item.path)));
        }
        let hash = format!("{:x}", Sha256::digest(&data));
        if !item.sha256.eq_ignore_ascii_case(&hash) {
            return Err(ValidationError(format!("{}: sha256 mismatch", item.path)));
        }
        if item.kind == ItemKind::Loop {
            let (tempo, bars) = (
                item.tempo
                    .ok_or_else(|| ValidationError(format!("{}: loop needs tempo", item.path)))?,
                item.bars
                    .ok_or_else(|| ValidationError(format!("{}: loop needs bars", item.path)))?,
            );
            let beats = item
                .meter
                .as_deref()
                .and_then(|m| m.split('/').next())
                .and_then(|n| n.parse::<u32>().ok())
                .ok_or_else(|| ValidationError(format!("{}: invalid meter", item.path)))?;
            let expected = 48_000.0 * 60.0 * beats as f64 * bars as f64 / tempo;
            if !tempo.is_finite() || tempo <= 0.0 || (expected - item.frames as f64).abs() > 0.5 {
                return Err(ValidationError(format!(
                    "{}: loop frame count does not match tempo/meter/bars",
                    item.path
                )));
            }
        }
    }
    let mut actual = std::collections::BTreeSet::new();
    collect_files(dir, dir, &mut actual)?;
    actual.remove(Path::new("pack.json"));
    if actual != listed {
        return Err(ValidationError(
            "pack files do not match manifest items".into(),
        ));
    }
    Ok(manifest)
}

fn collect_files(
    root: &Path,
    at: &Path,
    out: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<(), ValidationError> {
    for ent in fs::read_dir(at).map_err(|e| ValidationError(e.to_string()))? {
        let ent = ent.map_err(|e| ValidationError(e.to_string()))?;
        let p = ent.path();
        if p.is_dir() {
            collect_files(root, &p, out)?
        } else {
            out.insert(p.strip_prefix(root).unwrap().to_path_buf());
        }
    }
    Ok(())
}
fn valid_version(v: &str) -> bool {
    let v = v.strip_prefix('v').unwrap_or(v);
    let mut p = v.split('.');
    (0..3).all(|_| p.next().and_then(|x| x.parse::<u64>().ok()).is_some()) && p.next().is_none()
}

/// Write interleaved floating point PCM as little-endian 24-bit WAV.
pub fn write_wav24(
    sample_rate: u32,
    channels: u16,
    samples: &[f32],
) -> Result<Vec<u8>, ValidationError> {
    if sample_rate == 0 || channels == 0 || samples.len() % channels as usize != 0 {
        return Err(ValidationError("invalid WAV stream shape".into()));
    }
    let data_len = samples
        .len()
        .checked_mul(3)
        .ok_or_else(|| ValidationError("WAV too large".into()))?;
    let riff_len = 36usize
        .checked_add(data_len)
        .ok_or_else(|| ValidationError("WAV too large".into()))?;
    if riff_len > u32::MAX as usize {
        return Err(ValidationError("WAV exceeds RIFF limit".into()));
    }
    let mut out = Vec::with_capacity(riff_len + 8);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(riff_len as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * channels as u32 * 3).to_le_bytes());
    out.extend_from_slice(&(channels * 3).to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &s in samples {
        let x = (s.clamp(-1.0, 1.0) as f64 * 8_388_607.0).round() as i32;
        let b = x.to_le_bytes();
        out.extend_from_slice(&b[..3]);
    }
    Ok(out)
}

/// Decode the canonical PCM WAV subset emitted by [`write_wav24`].
pub fn read_wav24(data: &[u8]) -> Result<(u32, u16, Vec<f32>), ValidationError> {
    if data.len() < 44
        || &data[..4] != b"RIFF"
        || &data[8..12] != b"WAVE"
        || &data[12..16] != b"fmt "
        || &data[36..40] != b"data"
        || u16::from_le_bytes([data[20], data[21]]) != 1
        || u16::from_le_bytes([data[34], data[35]]) != 24
    {
        return Err(ValidationError("unsupported WAV format".into()));
    }
    let channels = u16::from_le_bytes([data[22], data[23]]);
    let rate = u32::from_le_bytes(data[24..28].try_into().unwrap());
    let n = u32::from_le_bytes(data[40..44].try_into().unwrap()) as usize;
    if channels == 0 || n % 3 != 0 || data.len() != 44 + n {
        return Err(ValidationError("invalid WAV data length".into()));
    }
    let mut samples = Vec::with_capacity(n / 3);
    for b in data[44..].chunks_exact(3) {
        let x = ((b[2] as i32) << 24 | (b[1] as i32) << 16 | (b[0] as i32) << 8) >> 8;
        samples.push(x as f32 / 8_388_608.0);
    }
    Ok((rate, channels, samples))
}

/// A small, deterministic Standard MIDI File type 0 writer. Events are
/// `(tick, status, data1, data2)`; only channel voice messages are accepted.
pub fn write_smf(
    events: &[(u32, u8, u8, u8)],
    ticks_per_quarter: u16,
) -> Result<Vec<u8>, ValidationError> {
    if ticks_per_quarter == 0 {
        return Err(ValidationError(
            "MIDI ticks per quarter must be nonzero".into(),
        ));
    }
    let mut sorted = events.to_vec();
    sorted.sort_by_key(|e| e.0);
    let mut track = Vec::new();
    let mut last = 0;
    for (tick, status, a, b) in sorted {
        if status & 0x80 == 0 || status >= 0xf0 || a >= 0x80 || b >= 0x80 {
            return Err(ValidationError(
                "only channel MIDI events are supported".into(),
            ));
        }
        track.extend_from_slice(&vlq(tick
            .checked_sub(last)
            .ok_or_else(|| ValidationError("MIDI event order".into()))?));
        last = tick;
        track.extend_from_slice(&[status, a, b]);
    }
    track.extend_from_slice(&[0, 0xff, 0x2f, 0]);
    if track.len() > u32::MAX as usize {
        return Err(ValidationError("MIDI track too large".into()));
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&ticks_per_quarter.to_be_bytes());
    out.extend_from_slice(b"MTrk");
    out.extend_from_slice(&(track.len() as u32).to_be_bytes());
    out.extend_from_slice(&track);
    Ok(out)
}
fn vlq(mut n: u32) -> Vec<u8> {
    let mut buf = [0u8; 4];
    let mut i = 3;
    buf[i] = (n & 0x7f) as u8;
    while {
        n >>= 7;
        n > 0
    } {
        i -= 1;
        buf[i] = ((n & 0x7f) as u8) | 0x80;
    }
    buf[i..].to_vec()
}

/// Basic pack metrics for interleaved audio (48 kHz mono/stereo). LUFS uses
/// the framework's integrated BS.1770 meter; true peak uses the fine meter.
pub fn audio_metrics(samples: &[f32], channels: usize) -> Result<(f64, f64), ValidationError> {
    use stave_measure::loudness::{LevelMeasure, Lufs, TruePeak};
    if channels == 0 || samples.len() % channels != 0 {
        return Err(ValidationError("invalid audio channel shape".into()));
    }
    let planar: Vec<Vec<f32>> = (0..channels)
        .map(|c| samples.iter().skip(c).step_by(channels).copied().collect())
        .collect();
    let refs: Vec<&[f32]> = planar.iter().map(Vec::as_slice).collect();
    Ok((
        Lufs::integrated()
            .measure(&refs, 48_000.0)
            .unwrap_or(f64::NEG_INFINITY),
        TruePeak::FINE
            .measure(&refs, 48_000.0)
            .unwrap_or(f64::NEG_INFINITY),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wav24_round_trips_signed_samples_and_shape() {
        let wav = write_wav24(48_000, 2, &[-1.0, -0.5, 0.0, 0.5, 1.0, 0.25]).unwrap();
        let (rate, ch, x) = read_wav24(&wav).unwrap();
        assert_eq!((rate, ch), (48_000, 2));
        assert!((x[0] + 1.0).abs() < 2e-7 && (x[3] - 0.5).abs() < 2e-7 && x[4] < 1.0);
    }
    #[test]
    fn midi_writer_emits_type_zero_track_with_sorted_delta_events() {
        let midi = write_smf(&[(96, 0x80, 60, 0), (0, 0x90, 60, 100)], 96).unwrap();
        assert_eq!(&midi[..4], b"MThd");
        assert_eq!(u16::from_be_bytes([midi[8], midi[9]]), 0);
        assert!(midi.windows(3).any(|w| w == [0x90, 60, 100]));
        assert!(midi.windows(3).any(|w| w == [0x80, 60, 0]));
    }
    #[test]
    fn rejects_bad_wav_shape_and_midi_status() {
        assert!(write_wav24(48_000, 2, &[0.0]).is_err());
        assert!(write_smf(&[(0, 0xf0, 0, 0)], 96).is_err());
    }
}
