//! Handing things to macOS: a file shown in Finder, a folder or a web
//! page opened (`open`, which returns at once).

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

fn run(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    std::process::Command::new("open")
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not run open: {e}"))
}

/// Select `path` in a Finder window.
pub fn reveal(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} is not there", path.display()));
    }
    run(&["-R".as_ref(), path.as_os_str()])
}

/// Open the folder `dir` in Finder, making it first if it is missing.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    run(&[dir.as_os_str()])
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    run(&[url.as_ref()])
}
