//! Handing things to macOS: a file shown in Finder, a folder or a web
//! page opened (`open`, which returns at once).

use std::path::Path;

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
