//! The user's folders on this platform, read from the environment:
//!
//! ```text
//!            home            settings
//! macOS      $HOME           ~/Library/Application Support/Bitdepth
//! Windows    %USERPROFILE%   %APPDATA%\Bitdepth
//! elsewhere  $HOME           $XDG_CONFIG_HOME/bitdepth (~/.config/bitdepth)
//! ```
//!
//! Each function takes the environment as a lookup so a test names its own.

use std::ffi::OsString;
use std::path::PathBuf;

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

/// The user's home folder (empty if the environment names none).
pub fn home(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    folder(&var, os::HOME).unwrap_or_default()
}

/// Bitdepth's settings folder.
pub fn support(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    os::support(&var)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::OsString;
    use std::path::PathBuf;

    pub const HOME: &str = "HOME";

    pub fn support(var: &impl Fn(&str) -> Option<OsString>) -> PathBuf {
        super::home(var).join("Library/Application Support/Bitdepth")
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::path::PathBuf;

    pub const HOME: &str = "USERPROFILE";

    /// `%APPDATA%` (the roaming profile, where settings belong); a
    /// session without it has the folder Windows would have named.
    pub fn support(var: &impl Fn(&str) -> Option<OsString>) -> PathBuf {
        super::folder(var, "APPDATA")
            .unwrap_or_else(|| super::home(var).join("AppData").join("Roaming"))
            .join("Bitdepth")
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod xdg {
    use std::ffi::OsString;
    use std::path::PathBuf;

    pub const HOME: &str = "HOME";

    /// `$XDG_CONFIG_HOME` when it is an absolute path (the specification
    /// ignores a relative one), else `~/.config`.
    pub fn support(var: &impl Fn(&str) -> Option<OsString>) -> PathBuf {
        super::folder(var, "XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| super::home(var).join(".config"))
            .join("bitdepth")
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

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_keeps_settings_in_application_support() {
        let e = env(&[("HOME", "/Users/a")]);
        assert_eq!(home(&e), PathBuf::from("/Users/a"));
        assert_eq!(
            support(&e),
            PathBuf::from("/Users/a/Library/Application Support/Bitdepth")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_settings_in_appdata_and_never_reads_home() {
        let e = env(&[
            ("HOME", r"C:\msys\home\a"),
            ("USERPROFILE", r"C:\Users\a"),
            ("APPDATA", r"D:\Roaming"),
        ]);
        assert_eq!(home(&e), PathBuf::from(r"C:\Users\a"));
        assert_eq!(support(&e), PathBuf::from(r"D:\Roaming\Bitdepth"));
        let bare = env(&[("USERPROFILE", r"C:\Users\a"), ("APPDATA", "")]);
        assert_eq!(
            support(&bare),
            PathBuf::from(r"C:\Users\a\AppData\Roaming\Bitdepth")
        );
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn settings_follow_the_xdg_base_directory() {
        let e = env(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/cfg")]);
        assert_eq!(home(&e), PathBuf::from("/home/a"));
        assert_eq!(support(&e), PathBuf::from("/cfg/bitdepth"));
        for unset in [
            env(&[("HOME", "/home/a")]),
            env(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "relative")]),
            env(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "")]),
        ] {
            assert_eq!(support(&unset), PathBuf::from("/home/a/.config/bitdepth"));
        }
    }
}
