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
fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not run {program}: {e}"))
}

/// macOS: `open` shows a folder or a page, `open -R` selects a file in Finder.
#[cfg(target_os = "macos")]
mod os {
    use std::ffi::OsStr;
    use std::path::Path;

    pub fn open(target: &OsStr) -> Result<(), String> {
        super::run("open", &[target])
    }

    pub fn reveal(path: &Path) -> Result<(), String> {
        super::run("open", &["-R".as_ref(), path.as_os_str()])
    }
}

/// Windows: Explorer shows a folder, `/select,` selects a file in it, and
/// the shell's URL handler opens a page in the default browser.
#[cfg(windows)]
mod os {
    use std::ffi::{OsStr, OsString};
    use std::path::Path;

    pub fn open(target: &OsStr) -> Result<(), String> {
        if Path::new(target).is_dir() {
            super::run("explorer.exe", &[target])
        } else {
            super::run(
                "rundll32.exe",
                &["url.dll,FileProtocolHandler".as_ref(), target],
            )
        }
    }

    pub fn reveal(path: &Path) -> Result<(), String> {
        let mut select = OsString::from("/select,");
        select.push(path);
        super::run("explorer.exe", &[&select])
    }
}

/// Elsewhere: `xdg-open` shows a folder or a page; a file is shown by
/// opening its folder (no file manager is common to every desktop).
#[cfg(not(any(target_os = "macos", windows, target_arch = "wasm32")))]
mod os {
    use std::ffi::OsStr;
    use std::path::Path;

    pub fn open(target: &OsStr) -> Result<(), String> {
        super::run("xdg-open", &[target])
    }

    pub fn reveal(path: &Path) -> Result<(), String> {
        open(path.parent().unwrap_or(path).as_os_str())
    }
}

/// The web build hands nothing to a desktop.
#[cfg(target_arch = "wasm32")]
mod os {
    use std::ffi::OsStr;
    use std::path::Path;

    pub fn open(_target: &OsStr) -> Result<(), String> {
        Err("not available in the browser".into())
    }

    pub fn reveal(_path: &Path) -> Result<(), String> {
        Err("not available in the browser".into())
    }
}

/// Select `path` in a file-manager window.
pub fn reveal(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} is not there", path.display()));
    }
    os::reveal(path)
}

/// Open the folder `dir` in the file manager, making it first if it is missing.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    os::open(dir.as_os_str())
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    os::open(url.as_ref())
}
