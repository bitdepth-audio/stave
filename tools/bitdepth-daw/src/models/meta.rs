//! What the browser and the API say about a model file, read from its
//! header (`header.rs`): its name, network, training rate, the gear it
//! models as NAM's metadata tags it (`gear_type`, `gear_make`,
//! `gear_model`, `tone_type`) and how close the model came (validation
//! ESR). A Replica model's `replica` block fills in what NAM's metadata
//! leaves out (docs/replica-model-format.md in the stave repo).

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

/// One model file, described.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelMeta {
    pub path: PathBuf,
    pub name: String,
    /// "WaveNet", "LSTM", "Slimmable" or the file's own word.
    pub architecture: String,
    /// The size preset ("standard", "lite", "feather", "nano"), or the
    /// network's shape ("LSTM 16") when it is none of them.
    pub size: Option<String>,
    /// The rate it was trained at, Hz.
    pub sample_rate: Option<f64>,
    pub gear_type: Option<String>,
    pub gear_make: Option<String>,
    pub gear_model: Option<String>,
    pub tone_type: Option<String>,
    pub modeled_by: Option<String>,
    /// Validation error-to-signal ratio, when the file records it.
    pub esr: Option<f64>,
    /// A Replica model (carries calibration and training metrics).
    pub replica: bool,
    /// Why the header could not be read (the file is listed anyway).
    pub error: Option<String>,
}

/// The name a model file shows under when it names none: its file name
/// without `.replica.json` / `.nam`.
pub fn file_title(path: &Path) -> String {
    let file = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let lower = file.to_ascii_lowercase();
    [".replica.json", ".nam"]
        .iter()
        .find(|e| lower.ends_with(*e))
        .map_or(file.clone(), |e| file[..file.len() - e.len()].to_string())
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "null")
        .map(String::from)
}

fn at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |v, k| v.get(k))
}

impl ModelMeta {
    /// The model file at `path`, described from its header (an unreadable
    /// one carries the reason in `error`).
    pub fn read(path: &Path) -> ModelMeta {
        match super::header::read(path) {
            Ok(m) => ModelMeta::from_members(path, &m),
            Err(e) => ModelMeta {
                error: Some(e),
                ..ModelMeta::from_members(path, &Map::new())
            },
        }
    }

    pub fn from_members(path: &Path, m: &Map<String, Value>) -> ModelMeta {
        let none = Value::Null;
        let meta = m.get("metadata").unwrap_or(&none);
        let replica = m.get("replica");
        let config = m.get("config").unwrap_or(&none);
        let arch = text(m.get("architecture")).unwrap_or_default();
        let architecture = match arch.as_str() {
            "WaveNet" => "WaveNet".to_string(),
            "LSTM" => "LSTM".to_string(),
            "SlimmableContainer" => "Slimmable".to_string(),
            "" => "?".to_string(),
            other => other.to_string(),
        };
        let size = replica
            .and_then(|r| text(r.get("size")))
            .or_else(|| shape(&arch, config));
        let esr = replica
            .and_then(|r| at(r, &["metrics", "validation_esr"]))
            .or_else(|| at(meta, &["training", "validation_esr"]))
            .or_else(|| meta.get("validation_esr"))
            .and_then(Value::as_f64);
        let sample_rate = m
            .get("sample_rate")
            .or_else(|| replica.and_then(|r| r.get("sample_rate")))
            .and_then(Value::as_f64)
            .filter(|r| *r > 0.0);
        let name = replica
            .and_then(|r| text(r.get("name")))
            .or_else(|| text(meta.get("name")))
            .unwrap_or_else(|| file_title(path));
        ModelMeta {
            path: path.to_path_buf(),
            name,
            architecture,
            size,
            sample_rate,
            gear_type: text(meta.get("gear_type")),
            gear_make: text(meta.get("gear_make")),
            gear_model: text(meta.get("gear_model")),
            tone_type: text(meta.get("tone_type")),
            modeled_by: text(meta.get("modeled_by")),
            esr,
            replica: replica.is_some(),
            error: None,
        }
    }

    /// The compact second line: network, rate, gear, tone, ESR.
    pub fn detail(&self) -> String {
        if let Some(e) = &self.error {
            return format!("can't read: {e}");
        }
        let mut parts = vec![match &self.size {
            Some(s) => format!("{} {s}", self.architecture),
            None => self.architecture.clone(),
        }];
        if let Some(r) = self.sample_rate {
            parts.push(format!("{} kHz", trim(r / 1000.0)));
        }
        let gear: Vec<&str> = [&self.gear_make, &self.gear_model]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        if !gear.is_empty() {
            parts.push(gear.join(" "));
        }
        if let Some(t) = &self.tone_type {
            parts.push(t.replace('_', " "));
        }
        if let Some(e) = self.esr {
            parts.push(format!("ESR {}", esr_text(e)));
        }
        parts.join(" · ")
    }

    /// The group the browser lists it under.
    pub fn group(&self) -> &'static str {
        match self
            .gear_type
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("amp") => "Amps",
            Some("preamp") => "Preamps",
            Some("pedal") => "Pedals",
            Some("pedal_amp") => "Pedal + amp",
            Some("amp_cab") => "Amp + cab",
            Some("amp_pedal_cab") => "Full rigs",
            Some("studio") => "Studio gear",
            _ if self.replica => "Your captures",
            _ => "Other",
        }
    }
}

/// The browser's group order (a group with no models is not shown).
pub const GROUPS: [&str; 9] = [
    "Your captures",
    "Amps",
    "Preamps",
    "Pedals",
    "Pedal + amp",
    "Amp + cab",
    "Full rigs",
    "Studio gear",
    "Other",
];

/// A WaveNet's size from its first array's channels (NAM's presets:
/// standard 16, lite 12, feather 8, nano 4), an LSTM's from its shape.
fn shape(arch: &str, config: &Value) -> Option<String> {
    match arch {
        "WaveNet" => {
            let c = at(config, &["layers"])?.get(0)?.get("channels")?.as_u64()?;
            Some(match c {
                16 => "standard".into(),
                12 => "lite".into(),
                8 => "feather".into(),
                4 => "nano".into(),
                c => format!("{c} ch"),
            })
        }
        "LSTM" => {
            let h = config.get("hidden_size")?.as_u64()?;
            Some(
                match config
                    .get("num_layers")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                {
                    1 => format!("{h}"),
                    l => format!("{l}×{h}"),
                },
            )
        }
        _ => None,
    }
}

/// `x` with no trailing zeros ("48", "44.1").
fn trim(x: f64) -> String {
    let s = format!("{x:.1}");
    s.strip_suffix(".0").map_or(s.clone(), String::from)
}

/// An ESR in as few digits as tell it ("0.0042", "1.2e-5").
fn esr_text(e: f64) -> String {
    if e >= 0.001 || e == 0.0 {
        format!("{e:.4}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        format!("{e:.1e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference `.nam` files stave-dsp's tests read (written by NAM's
    /// own exporter: `sample_rate` after the weights).
    fn reference(name: &str) -> PathBuf {
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/stave-dsp/tests/reference/nam"
        ))
        .join(name)
    }

    #[test]
    fn a_real_nam_file_is_described_from_its_header() {
        let m = ModelMeta::read(&reference("wavenet_standard.nam"));
        assert_eq!(m.error, None);
        assert_eq!(
            (m.architecture.as_str(), m.size.as_deref(), m.sample_rate),
            ("WaveNet", Some("nano"), Some(48_000.0))
        );
        assert_eq!(
            m.name, "wavenet_standard",
            "no name in its metadata: the file's"
        );
        let l = ModelMeta::read(&reference("lstm.nam"));
        assert_eq!(
            (l.architecture.as_str(), l.size.as_deref()),
            ("LSTM", Some("2×5"))
        );
        assert_eq!(l.detail(), "LSTM 2×5 · 48 kHz");
        assert_eq!(
            ModelMeta::read(&reference("container.nam")).architecture,
            "Slimmable"
        );
    }

    #[test]
    fn a_replica_model_is_described_from_its_replica_block() {
        let p = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../stave-plugins/plugins/replica/tests/fixtures/tanh-amp-lite.replica.json"
        ));
        if !p.exists() {
            eprintln!("stave-plugins not beside stave: skipped");
            return;
        }
        let m = ModelMeta::read(&p);
        assert_eq!(m.error, None);
        assert!(m.replica);
        assert_eq!(
            (m.architecture.as_str(), m.size.as_deref(), m.sample_rate),
            ("WaveNet", Some("lite"), Some(48_000.0))
        );
        assert!(m.esr.is_some_and(|e| e > 0.0 && e < 0.1), "{:?}", m.esr);
        assert_eq!(m.group(), "Your captures");
    }

    #[test]
    fn nam_gear_metadata_groups_and_describes_a_model() {
        let dir = crate::projects::scratch("meta-gear");
        let p = dir.join("Deluxe.nam");
        let doc = serde_json::json!({
            "version": "0.5.2",
            "metadata": {"name": "Deluxe Crunch", "gear_type": "amp", "gear_make": "Fender", "gear_model": "Deluxe Reverb", "tone_type": "hi_gain", "training": {"validation_esr": 0.00421}},
            "architecture": "WaveNet",
            "config": {"layers": [{"channels": 16}, {"channels": 8}], "head_scale": 0.02},
            "weights": [0.1, 0.2],
            "sample_rate": 48000
        });
        std::fs::write(&p, doc.to_string()).unwrap();
        let m = ModelMeta::read(&p);
        assert_eq!(m.group(), "Amps");
        assert_eq!(
            m.detail(),
            "WaveNet standard · 48 kHz · Fender Deluxe Reverb · hi gain · ESR 0.0042"
        );
        assert_eq!(m.name, "Deluxe Crunch");
        let broken = dir.join("Broken.nam");
        std::fs::write(&broken, "nope").unwrap();
        let b = ModelMeta::read(&broken);
        assert_eq!((b.name.as_str(), b.error.is_some()), ("Broken", true));
    }
}
