//! One catalog entry.

use super::PluginId;

/// The vendor name Bitdepth's own plugins carry.
pub const BITDEPTH_VENDOR: &str = "Bitdepth Audio";

/// A plugin's format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    Vst3,
    Clap,
    AudioUnit,
}

/// What a plugin does, as far as its metadata says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Driven by notes, no audio input.
    Instrument,
    /// Processes audio.
    Effect,
    /// The bundle carries no metadata that says (a VST3 without a
    /// `moduleinfo.json`, any CLAP). Opening it settles it:
    /// [`InsertControl::is_instrument`](crate::InsertControl::is_instrument).
    Unknown,
}

/// An installed plugin, as the catalog read it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PluginInfo {
    /// Stable across scans and sessions: what a project stores.
    pub id: PluginId,
    pub name: String,
    /// Empty when the metadata names none.
    pub vendor: String,
    pub format: Format,
    pub kind: Kind,
}

impl PluginInfo {
    /// One of Bitdepth's own: its vendor, or a bundle named `Bitdepth*`.
    pub fn is_bitdepth(&self) -> bool {
        self.vendor == BITDEPTH_VENDOR
            || matches!(&self.id, PluginId::Bundle(p) if p
                .file_stem()
                .is_some_and(|s| s.to_string_lossy().starts_with("Bitdepth")))
    }
}
