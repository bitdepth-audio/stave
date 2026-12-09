//! A VST3 bundle's `moduleinfo.json` (VST3 SDK 3.7+): the factory's
//! classes, written at build time, readable without loading the module.

use std::path::Path;

use serde_json::Value;

use super::id::ClassId;
use super::Kind;

/// The category of a class the host instantiates as a plugin.
const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

/// What an audio-module class declares.
pub struct ModuleInfo {
    pub name: String,
    pub vendor: String,
    pub kind: Kind,
    /// Its class id, if it gives a well-formed one.
    pub class: Option<ClassId>,
}

/// Every audio-module class the bundle's `moduleinfo.json` lists, if present.
pub fn read_all(bundle: &Path) -> Vec<ModuleInfo> {
    let Some(text) = [
        "Contents/Resources/moduleinfo.json",
        "Contents/moduleinfo.json",
    ]
    .iter()
    .find_map(|p| std::fs::read_to_string(bundle.join(p)).ok()) else {
        return Vec::new();
    };
    parse_all(&text)
}

pub(super) fn parse_all(text: &str) -> Vec<ModuleInfo> {
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(classes) = json.get("Classes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let text_of = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or_default().to_string();
    let factory_vendor = text_of(json.get("Factory Info").and_then(|f| f.get("Vendor")));
    classes
        .iter()
        .filter(|c| c.get("Category").and_then(Value::as_str) == Some(AUDIO_MODULE_CLASS))
        .map(|class| {
            let vendor = match text_of(class.get("Vendor")) {
                v if v.is_empty() => factory_vendor.clone(),
                v => v,
            };
            let instrument = class
                .get("Sub Categories")
                .and_then(Value::as_array)
                .is_some_and(|subs| subs.iter().any(|s| s.as_str() == Some("Instrument")));
            let id = class
                .get("CID")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok());
            ModuleInfo {
                name: text_of(class.get("Name")),
                vendor,
                kind: if instrument {
                    Kind::Instrument
                } else {
                    Kind::Effect
                },
                class: id,
            }
        })
        .collect()
}

#[cfg(test)]
fn parse(text: &str) -> Option<ModuleInfo> {
    parse_all(text).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_first_audio_module_class() {
        let text = r#"{
            "Factory Info": { "Vendor": "Xfer Records" },
            "Classes": [
                { "Category": "Component Controller Class", "Name": "Ctl" },
                { "Category": "Audio Module Class", "Name": "Serum 2",
                  "Sub Categories": ["Instrument", "Synth"] }
            ]
        }"#;
        let m = parse(text).unwrap();
        assert_eq!(
            (m.name.as_str(), m.vendor.as_str(), m.kind),
            ("Serum 2", "Xfer Records", Kind::Instrument)
        );
        assert!(parse("{ trailing: 1, }").is_none());
    }
}
