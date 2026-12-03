//! The note that a take is being written: `<project>/.recording.json`,
//! made when a recording starts and removed when its take is on the
//! timeline. Finding one when a project opens means Bloom crashed or was
//! killed mid-take (the session never learned of the files), so the take is
//! repaired and placed as the note describes (see `studio/takes.rs`).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The note, inside the project folder.
pub const FILE: &str = ".recording.json";

/// One file of the take.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub track: u32,
    pub file: String,
}

/// A take in progress.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    /// Where the take starts, beats.
    pub start: f64,
    /// How late its audio is against the timeline, seconds.
    pub late: f64,
    pub files: Vec<File>,
}

pub fn write(project: &Path, marker: &Marker) -> Result<(), String> {
    let bytes = serde_json::to_vec(marker).map_err(|e| e.to_string())?;
    crate::projects::atomic::write(&project.join(FILE), &bytes)
}

/// The note in `project`, if there is a readable one.
pub fn read(project: &Path) -> Option<Marker> {
    serde_json::from_slice(&std::fs::read(project.join(FILE)).ok()?).ok()
}

pub fn clear(project: &Path) {
    let _ = std::fs::remove_file(project.join(FILE));
}
