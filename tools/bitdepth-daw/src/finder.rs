//! Handing things to the desktop: a file shown in the file manager, a
//! folder or a web page opened, by the platform's own opener (which
//! returns at once).

use std::path::Path;
#[cfg(target_arch = "wasm32")]
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
pub use rfd::FileDialog;

#[cfg(target_arch = "wasm32")]
pub struct FileDialog;

#[cfg(target_arch = "wasm32")]
impl FileDialog {
    pub fn new() -> Self {
        Self
    }
    pub fn set_title(self, _title: &str) -> Self {
        self
    }
    pub fn set_directory<P: AsRef<Path>>(self, _dir: P) -> Self {
        self
    }
    pub fn set_file_name(self, _name: impl Into<String>) -> Self {
        self
    }
    pub fn add_filter(self, _name: &str, _exts: &[&str]) -> Self {
        self
    }
    pub fn pick_folder(self) -> Option<PathBuf> {
        None
    }
    pub fn pick_file(self) -> Option<PathBuf> {
        None
    }
    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        None
    }
    pub fn save_file(self) -> Option<PathBuf> {
        None
    }
}

/// Start the platform's opener and return at once.
#[cfg(not(target_arch = "wasm32"))]
fn run(mut opener: std::process::Command) -> Result<(), String> {
    opener.spawn().map(|_| ()).map_err(|e| {
        format!(
            "could not run {}: {e}",
            opener.get_program().to_string_lossy()
        )
    })
}

/// macOS: `open` shows a folder or a page, `open -R` selects a file in Finder.
#[cfg(target_os = "macos")]
mod os {
    use std::ffi::OsStr;
    use std::path::Path;
    use std::process::Command;

    pub fn open(target: &OsStr) -> Command {
        let mut opener = Command::new("open");
        opener.arg(target);
        opener
    }

    pub fn reveal(path: &Path) -> Command {
        let mut opener = Command::new("open");
        opener.arg("-R").arg(path);
        opener
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn open_shows_a_folder_or_a_page_and_selects_a_file() {
            let said = |c: Command| {
                let args: Vec<String> = c
                    .get_args()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                (c.get_program().to_string_lossy().into_owned(), args)
            };
            assert_eq!(
                said(open("/Volumes/a/My Songs".as_ref())),
                ("open".into(), vec!["/Volumes/a/My Songs".to_string()])
            );
            assert_eq!(
                said(reveal(Path::new("/Volumes/a/My Songs/take 1.wav"))),
                (
                    "open".into(),
                    vec!["-R".to_string(), "/Volumes/a/My Songs/take 1.wav".into()]
                )
            );
        }
    }
}

/// Windows: Explorer shows a folder, `/select,` selects a file in it, and
/// the shell's URL handler opens a page in the default browser.
#[cfg(windows)]
mod os {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    /// `program` after `lead`, its command line ending in `text` exactly
    /// as written (no quoting added, none escaped).
    fn verbatim(program: &str, lead: &[&str], text: &OsStr) -> Command {
        let mut command = Command::new(program);
        command.args(lead).raw_arg(text);
        command
    }

    /// Explorer's own syntax for a file to select: the switch, a comma,
    /// and the path in quotes of its own, which keep a space or a comma
    /// in the path from ending it. (Explorer reads its command line
    /// itself: the usual quoting, around the whole argument, is not the
    /// form it documents. A Windows path holds no quote to escape.)
    fn select(path: &Path) -> OsString {
        let mut select = OsString::from("/select,\"");
        select.push(path);
        select.push("\"");
        select
    }

    /// The opener for `target`, a folder or else a page or a file.
    fn opener(target: &OsStr, folder: bool) -> Command {
        let mut opener;
        if folder {
            opener = Command::new("explorer.exe");
        } else {
            opener = Command::new("rundll32.exe");
            opener.arg("url.dll,FileProtocolHandler");
        }
        opener.arg(target);
        opener
    }

    pub fn open(target: &OsStr) -> Command {
        opener(target, Path::new(target).is_dir())
    }

    pub fn reveal(path: &Path) -> Command {
        verbatim("explorer.exe", &[], &select(path))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn said(c: &Command) -> (String, Vec<String>) {
            let args = c
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            (c.get_program().to_string_lossy().into_owned(), args)
        }

        /// A capture's file: its folder's name always holds a space.
        const TAKE: &str = r"C:\Users\a\Music\Bitdepth\2026-11-29 14.22\take, 1.wav";

        #[test]
        fn a_file_is_selected_by_explorers_own_syntax() {
            assert_eq!(
                select(Path::new(TAKE)),
                OsString::from(
                    r#"/select,"C:\Users\a\Music\Bitdepth\2026-11-29 14.22\take, 1.wav""#
                )
            );
            assert_eq!(
                said(&reveal(Path::new(TAKE))),
                (
                    "explorer.exe".into(),
                    vec![
                        r#"/select,"C:\Users\a\Music\Bitdepth\2026-11-29 14.22\take, 1.wav""#
                            .to_string()
                    ]
                )
            );
        }

        #[test]
        fn the_selection_reaches_the_program_as_written() {
            // `echo` prints the rest of its command line as it got it.
            let out = verbatim("cmd.exe", &["/d", "/c", "echo"], &select(Path::new(TAKE)))
                .output()
                .unwrap();
            assert!(out.status.success());
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim_end(),
                r#"/select,"C:\Users\a\Music\Bitdepth\2026-11-29 14.22\take, 1.wav""#
            );
        }

        #[test]
        fn a_folder_opens_in_explorer_and_anything_else_by_the_shell() {
            assert_eq!(
                said(&opener(r"C:\Users\a\My Songs".as_ref(), true)),
                (
                    "explorer.exe".into(),
                    vec![r"C:\Users\a\My Songs".to_string()]
                )
            );
            assert_eq!(
                said(&opener("https://bitdepth.audio/bloom".as_ref(), false)),
                (
                    "rundll32.exe".into(),
                    vec![
                        "url.dll,FileProtocolHandler".to_string(),
                        "https://bitdepth.audio/bloom".into()
                    ]
                )
            );
        }
    }
}

/// Elsewhere: `xdg-open` shows a folder or a page; a file is shown by
/// opening its folder (no file manager is common to every desktop).
#[cfg(not(any(target_os = "macos", windows, target_arch = "wasm32")))]
mod os {
    use std::ffi::OsStr;
    use std::path::Path;
    use std::process::Command;

    pub fn open(target: &OsStr) -> Command {
        let mut opener = Command::new("xdg-open");
        opener.arg(target);
        opener
    }

    pub fn reveal(path: &Path) -> Command {
        open(path.parent().unwrap_or(path).as_os_str())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn xdg_open_shows_a_folder_or_a_page_and_a_files_folder() {
            let said = |c: Command| {
                let args: Vec<String> = c
                    .get_args()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                (c.get_program().to_string_lossy().into_owned(), args)
            };
            assert_eq!(
                said(open("/mnt/a/My Songs".as_ref())),
                ("xdg-open".into(), vec!["/mnt/a/My Songs".to_string()])
            );
            assert_eq!(
                said(reveal(Path::new("/mnt/a/My Songs/take 1.wav"))),
                ("xdg-open".into(), vec!["/mnt/a/My Songs".to_string()])
            );
            assert_eq!(
                said(reveal(Path::new("/"))),
                ("xdg-open".into(), vec!["/".to_string()]),
                "the root has no folder above it"
            );
        }
    }
}

/// The web build hands nothing to a desktop.
#[cfg(target_arch = "wasm32")]
mod os {
    use std::ffi::OsStr;
    use std::path::Path;

    /// No opener.
    pub struct Nothing;

    pub fn open(_target: &OsStr) -> Nothing {
        Nothing
    }

    pub fn reveal(_path: &Path) -> Nothing {
        Nothing
    }
}

#[cfg(target_arch = "wasm32")]
fn run(_opener: os::Nothing) -> Result<(), String> {
    Err("not available in the browser".into())
}

/// Select `path` in a file-manager window.
pub fn reveal(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} is not there", path.display()));
    }
    run(os::reveal(path))
}

/// Open the folder `dir` in the file manager, making it first if it is missing.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    run(os::open(dir.as_os_str()))
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    run(os::open(url.as_ref()))
}
