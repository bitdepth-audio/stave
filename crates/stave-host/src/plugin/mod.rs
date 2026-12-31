//! VST3 plugin hosting: load a bundle (or statically linked entry
//! points), drive its processor, reach its controller. A
//! [`LoadedPlugin`] is an [`Instance`](crate::instance::Instance), so
//! everything that measures plugins works on it unchanged.
//!
//! ```text
//! ara.rs        ARA 2: the factory on its own, binding an instance
//! bundle.rs      .vst3 on disk → CFBundle → executable
//! module.rs      entry points; bundleEntry/Exit; dlopen/dlclose
//! factory.rs     classes; picking the audio module
//! open.rs        the load sequence (traced, guard per step)
//! core.rs        the COM objects, torn down in spec order
//! loaded.rs      the live instance: process, state
//! split.rs       LoadedPlugin → Vst3Processor + Controller
//! processor.rs   the real-time half: params as IParameterChanges
//! midi_map.rs    IMidiMapping cached: CC/bend/pressure → param id
//! control.rs     the main-thread half: edit controller, state, restarts
//! controller.rs  parameters: inventory, writes, edits to the processor
//! telemetry.rs   a stave plugin's telemetry: taps, messages
//! transport.rs   the ProcessContext plugins see
//! trace.rs       the load trace (STAVE_HOST_TRACE=1 streams it)
//! com/           host-implemented COM objects + the Com<T> pointer
//! ```

pub mod ara;
mod bundle;
mod buses;
mod com;
mod control;
mod controller;
mod core;
mod error;
mod factory;
mod loaded;
mod midi_map;
mod module;
mod open;
mod processor;
pub mod sim;
mod split;
mod telemetry;
mod trace;
mod transport;

pub use bundle::Bundle;
pub use controller::ControllerHandle;
pub use error::HostError;
pub use factory::{ClassInfo, AUDIO_MODULE_CLASS};
pub use loaded::{ControllerKind, HostStats, LoadedPlugin, PluginInfo, PresetIoError};
pub use module::EntryPoints;
pub use processor::Vst3Processor;
pub use trace::{LoadTrace, TraceStep};
pub use transport::TransportConfig;
