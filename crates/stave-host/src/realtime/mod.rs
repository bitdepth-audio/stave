//! The real-time hosting API: a plugin split into a [`Processor`] (the
//! audio half, `Send`, allocation-free, movable between engine worker
//! threads) and a [`Controller`] (the main-thread half: names, ranges,
//! state, notifications, editor edits). [`Opened::split`] makes the pair
//! from anything a tool opens: a VST3, a CLAP, an Audio Unit or a stage.
//!
//! The [`Instance`](crate::instance::Instance) trait stays for the offline
//! tools (bench, validate, play); this API is for an engine that runs
//! plugins on its own threads, as VST3 and CLAP's threading contracts
//! require: parameter changes travel inside the `process` call that uses
//! them, addressed by index and sample offset, never as a separate
//! name-based write.
//!
//! How each format receives a block's [`ParamChange`]s:
//!
//! - VST3: `IParameterChanges` queues (one per param, points at their
//!   sample offsets) inside the same `process()` call as the audio.
//! - CLAP: `CLAP_EVENT_PARAM_VALUE` events at their sample offsets,
//!   merged in time order with the note events, inside one `process()`.
//! - Audio Units: each `AudioUnitRender` call is sliced at each change's frame and the
//!   parameter set between slices (AU v2 has no portable sample-offset
//!   event; slices are at least 16 frames, see `au::MIN_SLICE`).
//! - Stages: applied at the 32-frame grid line at or before the change
//!   ([`stages::SUB_BLOCK`](crate::stages::SUB_BLOCK)), the block cut
//!   there.
//!
//! A block's [`Expression`] (control changes, pitch bend, channel
//! pressure) reaches CLAP as `CLAP_EVENT_MIDI`, VST3 as parameter changes
//! through the plugin's `IMidiMapping` (cached at split), and Audio Units
//! as `MusicDeviceMIDIEvent`, each at its sample offset.
//!
//! Every queue is reserved when the plugin is opened or split; a change
//! or note past capacity is counted, never allocated for.
//!
//! ```text
//! param_change.rs  ParamChange: index + frame + normalized value
//! param_info.rs    ParamInfo: one param's fixed facts, by index
//! expression.rs    Expression: CC, pitch bend, pressure at a frame
//! midi_out.rs      MidiOut: notes as MIDI 1.0, or MPE, for MIDI-only plugins
//! task_pool.rs     TaskPool: the engine's workers, lent to a plugin
//! transport.rs     TransportInfo: the song position a block starts at
//! block.rs         Block: everything one process call carries
//! processor.rs     Processor: the audio half
//! reported.rs      Reported: latency/tail shared from main to audio half
//! controller.rs    Controller + ControlPort: the main-thread half
//! editor_owner.rs  EditorOwner: what the plugin's own editor opens from
//! notices.rs       Notices: what changed since the controller last looked
//! ```
//!
//! [`Opened::split`]: crate::opened::Opened::split

mod block;
mod controller;
mod editor_owner;
mod expression;
mod midi_out;
mod notices;
mod param_change;
mod param_info;
mod processor;
mod reported;
mod task_pool;
mod transport;

pub use block::Block;
pub use controller::{ControlPort, Controller};
pub use editor_owner::EditorOwner;
pub use expression::{
    Expression, ExpressionKind, VST3_AFTER_TOUCH, VST3_CONTROLLERS, VST3_PITCH_BEND,
};
pub use midi_out::{note_bytes, MidiOut};
pub use notices::Notices;
pub use param_change::ParamChange;
pub use param_info::ParamInfo;
pub(crate) use processor::block_length;
pub use processor::Processor;
pub use reported::Reported;
pub use task_pool::{InlinePool, TaskPool};
pub use transport::TransportInfo;
