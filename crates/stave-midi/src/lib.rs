//! MIDI input, on each system's own API.
//!
//! - [`sources`]: every MIDI source in the system, with display names.
//! - [`Input::open`]: one input connected to the sources a caller
//!   wants, following hot-plug so a newly plugged keyboard connects
//!   without a reopen. Messages are delivered to a callback.
//! - [`Input::open_events`]: the same, each source's input decoded into
//!   stave-core events (notes with ids, MPE and MIDI 2.0 per-note
//!   expression) by one decoder every backend feeds; [`Input::set_mpe`]
//!   and [`Input::statuses`] for its zones and what it could not read.
//! - [`host_to_nanos`], [`host_now`]: place a message's time (host
//!   ticks) on the caller's clock.
//! - [`VirtualSource`]: a source this process publishes, for loopback
//!   tests; on macOS [`VirtualSource::send_at`] stamps what it sends.
//!
//! One backend per system, each behind the same items:
//!
//! | | sources | hot-plug | a message's time | `VirtualSource` |
//! |-|-|-|-|-|
//! | macOS: CoreMIDI | endpoints | setup notifications | the packet's `mach_absolute_time` stamp | yes |
//! | Windows: WinMM | `midiIn` devices | the device list, read once a second | the driver's millisecond stamp on the monotonic clock | no (WinMM has none) |
//! | Linux: ALSA sequencer | readable ports | port announcements | arrival at the read thread, monotonic clock | yes |
//!
//! What each system hands over, and so what reaches the decoder: CoreMIDI
//! Universal MIDI Packets at MIDI 2.0 resolution (an event input's port
//! speaks MIDI 2.0; a message input's is MIDI 1.0's byte stream); WinMM
//! and the ALSA sequencer MIDI 1.0 messages.
//!
//! Elsewhere (wasm) the same items exist; [`sources`] is empty and
//! [`Input::open`] / [`VirtualSource::new`] return an error.

// Without a backend the parser and port still build and test, but
// only the tests use them.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
    allow(dead_code)
)]

mod deliver;
mod hotplug;
mod input;
mod parser;
mod port;
mod registry;
mod source;
mod source_state;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;

#[cfg(target_os = "windows")]
mod win;
#[cfg(target_os = "windows")]
use win as platform;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod stub;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
use stub as platform;

// What WinMM and the ALSA sequencer both lack: a host clock of their
// own, a stable source ID, and a thread that delivers.
#[cfg(any(target_os = "windows", target_os = "linux"))]
mod clock;
#[cfg(any(target_os = "windows", target_os = "linux"))]
mod named;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod no_virtual_source;
#[cfg(any(target_os = "windows", target_os = "linux"))]
mod worker;

pub use input::{Input, Lost};
pub use platform::{host_now, host_to_nanos, sources, VirtualSource};
pub use source::{Source, SourceStatus};
