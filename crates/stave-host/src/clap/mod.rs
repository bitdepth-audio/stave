//! CLAP hosting through clack's host crate: open a `.clap` bundle (or a
//! linked `clap_entry`), activate its first plugin at the host's rate and
//! block size, and drive it as an [`Instance`](crate::instance::Instance)
//! ([`ClapInstance`]) or split it into a real-time [`ClapProcessor`] and
//! a main-thread [`Controller`](crate::realtime::Controller)
//! ([`ClapPort`]).
//!
//! Notes and parameter changes reach the plugin as CLAP events at their
//! sample offsets inside one `process` call; the host offers
//! `thread-check`, `thread-pool` (served by the engine's
//! [`TaskPool`](crate::realtime::TaskPool)), `latency`, `tail`,
//! `params`, `state` and `log`.
//!
//! ```text
//! thread_role.rs  which CLAP role (main / audio) a thread holds
//! host.rs         clack's host handlers + the host extensions
//! open.rs         the load sequence; ClapError
//! audio_io.rs     the plugin's audio ports as preallocated buffers
//! events.rs       notes + param changes as one time-ordered event list
//! processor.rs    ClapProcessor: the real-time half
//! control.rs      ClapPort: the main-thread half
//! instance.rs     ClapInstance: both halves as an offline Instance
//! ```

mod audio_io;
mod control;
mod events;
mod host;
mod instance;
mod open;
mod processor;
mod thread_role;

pub use clack_host::entry::EntryDescriptor;
pub use control::ClapPort;
pub use instance::{ClapInfo, ClapInstance, EXTENSION};
pub use open::ClapError;
pub use processor::{ClapProcessor, ClapStats};
