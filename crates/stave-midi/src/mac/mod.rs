//! The CoreMIDI backend.

mod block;
mod cf_string;
mod conn;
mod ffi;
mod host_time;
mod hub;
mod input;
mod packets;
mod read_proc;
mod receive;
mod service;
mod sources;
mod virtual_source;

pub use host_time::{host_now, host_to_nanos};
pub(crate) use input::Input;
pub use sources::sources;
pub use virtual_source::VirtualSource;

/// `"<what> failed (OSStatus n)"` for a non-zero status.
fn check(status: ffi::midi::OSStatus, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed (OSStatus {status})"))
    }
}
