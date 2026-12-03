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
//! catalog/   scan(): PluginInfo per installed plugin, by format
//! insert/    Insert::open → InsertProcessor + InsertControl
//! ```

mod catalog;
mod insert;

pub use catalog::{scan, Format, Kind, PluginId, PluginInfo};
pub use insert::{Insert, InsertControl, InsertProcessor, MAX_CHANNELS};
pub use stave_host::realtime::{EditorOwner, Notices, ParamInfo};
