//! Live MIDI input for the Bitdepth DAW.
//!
//! - [`sources`]: every MIDI source in the system, with display names.
//! - [`Input::open`]: one input connected to all sources, following
//!   hot-plug so a newly plugged keyboard connects without a reopen.
//!   Messages arrive through a lock-free ring.
//! - [`Receiver::drain`]: drains controller events, optionally waking a dedicated consumer.
//! - [`host_to_nanos`], [`host_now`]: place a [`Message::time`] (host
//!   ticks) on the DAW's clock.
//! - [`VirtualSource`]: a source this process publishes, for loopback
//!   tests.
//!
//! One backend per system, each behind the same items:
//!
//! | | sources | hot-plug | `Message::time` | `VirtualSource` |
//! |-|-|-|-|-|
//! | macOS: CoreMIDI | endpoints | setup notifications | the packet's `mach_absolute_time` stamp | yes |
//! | Windows: WinMM | `midiIn` devices | the device list, read once a second | the driver's millisecond stamp on the monotonic clock | no (WinMM has none) |
//! | Linux: ALSA sequencer | readable ports | port announcements | arrival at the read thread, monotonic clock | yes |
//!
//! Elsewhere (wasm) the same items exist; [`sources`] is empty and
//! [`Input::open`] / [`VirtualSource::new`] return an error.

// Without a backend the parser and channel still build and test, but
// only the tests use them.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
    allow(dead_code)
)]

mod channel;
mod hotplug;
mod message;
mod parser;
mod port;
mod source;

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

pub use channel::Receiver;
pub use message::{Kind, Message};
pub use platform::{host_now, host_to_nanos, sources, Input, VirtualSource};
pub use source::Source;
