//! A plugin's stable identity.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// What names an installed plugin across scans and sessions.
///
/// Its text form ([`fmt::Display`], parsed back by [`FromStr`]) is what a
/// project file stores: the bundle path, the bundle path and a class id
/// (`path#32-hex-digits`), or `au:type/subtype/manufacturer`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PluginId {
    /// A VST3 or CLAP bundle on disk (a VST3 bundle's first audio module class).
    Bundle(PathBuf),
    /// A later audio module class of a multi-class VST3 bundle.
    Vst3Class(PathBuf, ClassId),
    /// An Audio Unit's `type subtype manufacturer` four-character codes.
    AudioUnit([String; 3]),
}

/// A VST3 class id: 16 bytes, written as 32 hex digits (upper case, as
/// `moduleinfo.json` has them; either case reads).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClassId(pub [u8; 16]);

impl fmt::Display for ClassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02X}"))
    }
}

impl FromStr for ClassId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let digits = s.as_bytes();
        if digits.len() != 32 || !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(format!("'{s}' is not a VST3 class id (32 hex digits)"));
        }
        let digit = |d: u8| (d as char).to_digit(16).unwrap_or_default() as u8;
        Ok(Self(std::array::from_fn(|i| {
            (digit(digits[2 * i]) << 4) | digit(digits[2 * i + 1])
        })))
    }
}

const AU_PREFIX: &str = "au:";

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bundle(p) => write!(f, "{}", p.display()),
            Self::Vst3Class(p, class) => write!(f, "{}#{class}", p.display()),
            Self::AudioUnit([t, s, m]) => write!(f, "{AU_PREFIX}{t}/{s}/{m}"),
        }
    }
}

impl FromStr for PluginId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(codes) = s.strip_prefix(AU_PREFIX) {
            let parts: Vec<&str> = codes.split('/').collect();
            return match parts.as_slice() {
                [t, s, m] => Ok(Self::AudioUnit([
                    t.to_string(),
                    s.to_string(),
                    m.to_string(),
                ])),
                _ => Err(format!("'{s}' is not au:type/subtype/manufacturer")),
            };
        }
        // A path may hold a `#` of its own: only a class id after the last one names a class.
        if let Some((path, Ok(class))) = s.rsplit_once('#').map(|(p, c)| (p, c.parse())) {
            return Ok(Self::Vst3Class(PathBuf::from(path), class));
        }
        Ok(Self::Bundle(PathBuf::from(s)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASS: ClassId = ClassId([
        0x56, 0x53, 0x54, 0x4e, 0x69, 0x4b, 0x37, 0x6b, 0x6f, 0x6e, 0x74, 0x61, 0x6b, 0x74, 0x20,
        0x37,
    ]);

    #[test]
    fn text_form_round_trips() {
        for id in [
            PluginId::Bundle("/Library/Audio/Plug-Ins/VST3/A b.vst3".into()),
            PluginId::Vst3Class("/Library/Audio/Plug-Ins/VST3/A b.vst3".into(), CLASS),
            PluginId::AudioUnit(["aufx".into(), "dely".into(), "appl".into()]),
        ] {
            assert_eq!(id.to_string().parse::<PluginId>(), Ok(id));
        }
        assert!("au:aufx/dely".parse::<PluginId>().is_err());
    }

    /// Projects hold these strings: each must read as the id it was
    /// written from and be written back letter for letter.
    #[test]
    fn the_ids_saved_in_projects_read_back_and_write_the_same_text() {
        let bundle = |p: &str| PluginId::Bundle(p.into());
        let saved = [
            (
                "/Library/Audio/Plug-Ins/VST3/BitdepthAnvil.vst3",
                bundle("/Library/Audio/Plug-Ins/VST3/BitdepthAnvil.vst3"),
            ),
            (
                "/Users/me/Library/Audio/Plug-Ins/CLAP/A b.clap",
                bundle("/Users/me/Library/Audio/Plug-Ins/CLAP/A b.clap"),
            ),
            (
                "C:\\Program Files\\Common Files\\VST3\\A.vst3",
                bundle("C:\\Program Files\\Common Files\\VST3\\A.vst3"),
            ),
            (
                "/Library/Audio/Plug-Ins/VST3/Take #2.vst3",
                bundle("/Library/Audio/Plug-Ins/VST3/Take #2.vst3"),
            ),
            (
                "/Library/Audio/Plug-Ins/VST3/Kontakt 7.vst3#5653544E694B376B6F6E74616B742037",
                PluginId::Vst3Class("/Library/Audio/Plug-Ins/VST3/Kontakt 7.vst3".into(), CLASS),
            ),
            (
                "au:aumu/dls /appl",
                PluginId::AudioUnit(["aumu".into(), "dls ".into(), "appl".into()]),
            ),
        ];
        for (text, id) in saved {
            assert_eq!(text.parse::<PluginId>().as_ref(), Ok(&id), "{text}");
            assert_eq!(id.to_string(), text);
        }
    }

    /// A class id is its bytes: the digits' case is not part of it.
    #[test]
    fn a_class_id_reads_in_either_case_and_is_refused_otherwise() {
        assert_eq!("5653544e694b376b6f6e74616b742037".parse(), Ok(CLASS));
        assert_eq!("5653544E694B376B6F6E74616B742037".parse(), Ok(CLASS));
        for bad in [
            "",
            "5653544E694B376B6F6E74616B74203",
            "5653544E694B376B6F6E74616B7420377",
            "5653544E694B376B6F6E74616B74203G",
            "+653544E694B376B6F6E74616B742037",
        ] {
            assert!(bad.parse::<ClassId>().is_err(), "{bad}");
        }
    }
}
