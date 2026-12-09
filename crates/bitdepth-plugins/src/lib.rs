//! The bridge between hosted plugins and the Bitdepth engine.
//!
//! - [`scan`] lists the installed VST3, CLAP and Audio Unit plugins
//!   without instantiating any of them, Bitdepth's own first.
//! - [`Insert::open`] opens one as a pair: an [`InsertProcessor`] that
//!   is a `bitdepth_engine::Processor` (parameter changes at their
//!   frames, notes, per-parameter automation lanes, the engine's task
//!   pool lent to the plugin, channel-count adaptation), and an
//!   [`InsertControl`] for the main thread (parameters, state, presets,
//!   notifications, the editor handle).
//!
//! ```text
//! catalog/        scan(): PluginInfo per installed plugin, by format
//! environment.rs  folders named by environment variables
//! insert/         Insert::open → InsertProcessor + InsertControl
//! ```

mod catalog;
pub mod environment;
#[cfg(not(target_arch = "wasm32"))]
mod insert;
#[cfg(target_arch = "wasm32")]
mod web;

pub use catalog::{scan, ClassId, Format, Kind, PluginId, PluginInfo};
#[cfg(not(target_arch = "wasm32"))]
pub use catalog::{user_folder, user_plugins};
#[cfg(not(target_arch = "wasm32"))]
pub use insert::{Insert, InsertControl, InsertProcessor, MAX_CHANNELS};
#[cfg(not(target_arch = "wasm32"))]
pub use stave_host::realtime::{EditorOwner, Notices, ParamInfo};
#[cfg(target_arch = "wasm32")]
pub use web::{
    register_web_plugin, EditorOwner, Insert, InsertControl, InsertProcessor, Notices, ParamInfo,
    WebDsp, WebPluginEntry, WebUi, MAX_CHANNELS,
};
