//! The macOS implementation.

mod aggregate;
mod cf;
mod device_watcher;
mod devices;
pub(crate) mod ffi;
mod format;
#[cfg(test)]
mod hardware_tests;
mod host_time;
mod io_proc;
mod latency_query;
mod listener;
mod negotiate;
mod overload;
mod property;
mod stream;
mod stream_watch;
mod thread_policy;
mod worker_setup;
mod workgroup;

pub use device_watcher::DeviceWatcher;
pub use devices::{default_device, device_alive, devices};
pub use host_time::{host_time_now, host_time_to_nanos};
pub use stream::Stream;
pub use thread_policy::{set_realtime_policy, set_time_constraint};
pub use worker_setup::{current_worker_status, WorkerStatus};
pub use workgroup::{JoinToken, Workgroup};
