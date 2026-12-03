//! A plugin's stable identity.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// What names an installed plugin across scans and sessions.
///
/// Its text form ([`fmt::Display`], parsed back by [`FromStr`]) is what a
/// project file stores: the bundle path, or `au:type/subtype/manufacturer`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PluginId {
    /// A VST3 or CLAP bundle on disk.
    Bundle(PathBuf),
    /// An Audio Unit's `type subtype manufacturer` four-character codes.
    AudioUnit([String; 3]),
}

const AU_PREFIX: &str = "au:";

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bundle(p) => write!(f, "{}", p.display()),
            Self::AudioUnit([t, s, m]) => write!(f, "{AU_PREFIX}{t}/{s}/{m}"),
        }
    }
}

impl FromStr for PluginId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let Some(codes) = s.strip_prefix(AU_PREFIX) else {
            return Ok(Self::Bundle(PathBuf::from(s)));
        };
        let parts: Vec<&str> = codes.split('/').collect();
        match parts.as_slice() {
            [t, s, m] => Ok(Self::AudioUnit([
                t.to_string(),
                s.to_string(),
                m.to_string(),
            ])),
            _ => Err(format!("'{s}' is not au:type/subtype/manufacturer")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_form_round_trips() {
        for id in [
            PluginId::Bundle("/Library/Audio/Plug-Ins/VST3/A b.vst3".into()),
            PluginId::AudioUnit(["aufx".into(), "dely".into(), "appl".into()]),
        ] {
            assert_eq!(id.to_string().parse::<PluginId>(), Ok(id));
        }
        assert!("au:aufx/dely".parse::<PluginId>().is_err());
    }
}
