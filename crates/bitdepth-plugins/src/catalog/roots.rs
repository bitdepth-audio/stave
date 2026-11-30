//! Where plugins are installed.

use std::path::PathBuf;

/// The `Library/Audio/Plug-Ins` folders, the user's first.
pub fn roots() -> Vec<PathBuf> {
    let system = PathBuf::from("/Library/Audio/Plug-Ins");
    match std::env::var_os("HOME") {
        Some(home) => vec![PathBuf::from(home).join("Library/Audio/Plug-Ins"), system],
        None => vec![system],
    }
}
