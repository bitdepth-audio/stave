//! Where plugins are installed, per format, the user's folder first:
//!
//! ```text
//!            VST3                                  CLAP
//! macOS      ~/Library/Audio/Plug-Ins/VST3         ~/Library/Audio/Plug-Ins/CLAP
//!            /Library/Audio/Plug-Ins/VST3          /Library/Audio/Plug-Ins/CLAP
//! Windows    %LOCALAPPDATA%\Programs\Common\VST3   %LOCALAPPDATA%\Programs\Common\CLAP
//!            %COMMONPROGRAMFILES%\VST3             %COMMONPROGRAMFILES%\CLAP
//! elsewhere  ~/.vst3                               ~/.clap
//!            /usr/lib/vst3, /usr/local/lib/vst3    /usr/lib/clap
//! ```
//!
//! (the locations the VST3 SDK and `clap/entry.h` name). The environment
//! is a lookup so a test names its own. Audio Units have no folders here:
//! the system's registry lists them.

use std::ffi::OsString;
use std::path::PathBuf;

use super::Format;

#[cfg(target_os = "macos")]
use mac as os;
#[cfg(windows)]
use windows as os;
#[cfg(not(any(target_os = "macos", windows)))]
use xdg as os;

/// A set variable that names a folder (an empty one names none).
fn folder(var: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    var(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The user's own folder for `format`'s plugins, if the environment names one.
pub fn user_folder(format: Format, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    os::user(format, &var)
}

/// The folder to show a person looking for their plugins: the one that
/// holds each format's folder where they share one, else the VST3 folder.
pub fn user_plugins(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    os::user_plugins(&var)
}

/// Every folder `format`'s plugins are installed in, the user's first.
pub fn roots(format: Format, var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = os::user(format, &var).into_iter().collect();
    all.extend(os::system(format, &var));
    all
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::Format;

    fn in_plug_ins(base: &Path, format: Format) -> Option<PathBuf> {
        let name = match format {
            Format::Vst3 => "VST3",
            Format::Clap => "CLAP",
            Format::AudioUnit => return None,
        };
        Some(base.join("Library/Audio/Plug-Ins").join(name))
    }

    pub fn user(format: Format, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        in_plug_ins(&super::folder(var, "HOME")?, format)
    }

    pub fn user_plugins(var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        Some(super::folder(var, "HOME")?.join("Library/Audio/Plug-Ins"))
    }

    pub fn system(format: Format, _var: &impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        in_plug_ins(Path::new("/"), format).into_iter().collect()
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::Format;

    fn named(base: PathBuf, format: Format) -> Option<PathBuf> {
        match format {
            Format::Vst3 => Some(base.join("VST3")),
            Format::Clap => Some(base.join("CLAP")),
            Format::AudioUnit => None,
        }
    }

    pub fn user_plugins(var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        Some(
            super::folder(var, "LOCALAPPDATA")?
                .join("Programs")
                .join("Common"),
        )
    }

    pub fn user(format: Format, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        named(user_plugins(var)?, format)
    }

    pub fn system(format: Format, var: &impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        super::folder(var, "COMMONPROGRAMFILES")
            .and_then(|common| named(common, format))
            .into_iter()
            .collect()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod xdg {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::Format;

    pub fn user(format: Format, var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        let home = super::folder(var, "HOME")?;
        match format {
            Format::Vst3 => Some(home.join(".vst3")),
            Format::Clap => Some(home.join(".clap")),
            Format::AudioUnit => None,
        }
    }

    pub fn user_plugins(var: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
        user(Format::Vst3, var)
    }

    pub fn system(format: Format, _var: &impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        let folders: &[&str] = match format {
            Format::Vst3 => &["/usr/lib/vst3", "/usr/local/lib/vst3"],
            Format::Clap => &["/usr/lib/clap"],
            Format::AudioUnit => &[],
        };
        folders.iter().map(PathBuf::from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_scans_the_users_and_the_systems_plug_ins() {
        let e = env(&[("HOME", "/Users/a")]);
        assert_eq!(
            roots(Format::Vst3, &e),
            paths(&[
                "/Users/a/Library/Audio/Plug-Ins/VST3",
                "/Library/Audio/Plug-Ins/VST3"
            ])
        );
        assert_eq!(
            roots(Format::Clap, &e),
            paths(&[
                "/Users/a/Library/Audio/Plug-Ins/CLAP",
                "/Library/Audio/Plug-Ins/CLAP"
            ])
        );
        assert_eq!(
            roots(Format::Vst3, env(&[])),
            paths(&["/Library/Audio/Plug-Ins/VST3"])
        );
        assert_eq!(
            user_plugins(&e),
            Some(PathBuf::from("/Users/a/Library/Audio/Plug-Ins"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_scans_the_users_programs_and_common_files() {
        let e = env(&[
            ("LOCALAPPDATA", r"C:\Users\a\AppData\Local"),
            ("COMMONPROGRAMFILES", r"C:\Program Files\Common Files"),
            ("HOME", r"C:\never"),
        ]);
        assert_eq!(
            roots(Format::Vst3, &e),
            paths(&[
                r"C:\Users\a\AppData\Local\Programs\Common\VST3",
                r"C:\Program Files\Common Files\VST3"
            ])
        );
        assert_eq!(
            roots(Format::Clap, &e),
            paths(&[
                r"C:\Users\a\AppData\Local\Programs\Common\CLAP",
                r"C:\Program Files\Common Files\CLAP"
            ])
        );
        assert_eq!(
            user_folder(Format::Vst3, &e),
            Some(PathBuf::from(
                r"C:\Users\a\AppData\Local\Programs\Common\VST3"
            ))
        );
        assert_eq!(
            user_plugins(&e),
            Some(PathBuf::from(r"C:\Users\a\AppData\Local\Programs\Common"))
        );
        assert!(roots(Format::Vst3, env(&[("LOCALAPPDATA", "")])).is_empty());
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn linux_scans_the_home_dot_folders_and_usr_lib() {
        let e = env(&[("HOME", "/home/a")]);
        assert_eq!(
            roots(Format::Vst3, &e),
            paths(&["/home/a/.vst3", "/usr/lib/vst3", "/usr/local/lib/vst3"])
        );
        assert_eq!(
            roots(Format::Clap, &e),
            paths(&["/home/a/.clap", "/usr/lib/clap"])
        );
        assert_eq!(
            user_folder(Format::Clap, &e),
            Some(PathBuf::from("/home/a/.clap"))
        );
        assert_eq!(user_plugins(&e), Some(PathBuf::from("/home/a/.vst3")));
    }

    #[test]
    fn audio_units_have_no_folders() {
        assert!(roots(Format::AudioUnit, env(&[])).is_empty());
        assert_eq!(user_folder(Format::AudioUnit, env(&[])), None);
    }
}
