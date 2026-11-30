//! `EditorOwner` — the plugin object a host creates the plugin's own
//! editor from, as each format names it. An embedder (`bitdepth-editor`)
//! takes it from [`Controller::editor_owner`](super::Controller::editor_owner)
//! and does the format's GUI calls itself.

use clap_sys::plugin::clap_plugin;
use stave_vst3_sys::FUnknown;

/// Borrowed from the [`Controller`](super::Controller) that handed it
/// out: valid while that controller lives, and used on the main thread
/// only (both formats pin their GUI calls there).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorOwner {
    /// The edit controller (or a single-object component, which is its
    /// own controller): `queryInterface(IEditController)` →
    /// `createView("editor")`.
    Vst3(*mut FUnknown),
    /// The plugin instance: `get_extension("clap.gui")`.
    Clap(*const clap_plugin),
}
