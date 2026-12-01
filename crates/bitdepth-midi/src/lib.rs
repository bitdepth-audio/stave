//! Live MIDI input for the Bitdepth DAW.
//!
//! - [`sources`]: every MIDI source in the system, with display names.
//! - [`Input::open`]: one CoreMIDI client and input port connected to all
//!   sources, following hot-plug so a newly plugged keyboard connects
//!   without a reopen. Messages arrive through a lock-free ring.
//! - [`Receiver::drain`]: drains controller events, optionally waking a dedicated consumer.
//! - [`host_to_nanos`], [`host_now`]: place a [`Message::time`] (host
//!   ticks, `mach_absolute_time`) on the DAW's clock.
//! - [`VirtualSource`]: a CoreMIDI source this process publishes, for
//!   loopback tests.
//!
//! Off macOS the same items exist; [`sources`] is empty and
//! [`Input::open`] / [`VirtualSource::new`] return an error.

// Off macOS the parser and channel still build and test, but only the
// tests use them.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

mod channel;
mod message;
mod parser;
mod source;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;

#[cfg(not(target_os = "macos"))]
mod stub;
#[cfg(not(target_os = "macos"))]
use stub as platform;

pub use channel::Receiver;
pub use message::{Kind, Message};
pub use platform::{host_now, host_to_nanos, sources, Input, VirtualSource};
pub use source::Source;
