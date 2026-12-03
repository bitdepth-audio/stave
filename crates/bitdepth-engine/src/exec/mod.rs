//! Executors: serial, and a dependency-counted parallel pool in the
//! Tracktion/Ardour style where the device callback thread is worker 0.

mod fan_out;
mod hooks;
mod parallel;
mod pool;
mod serial;
mod wait;
mod worker;

pub use hooks::ThreadHooks;
pub use wait::WaitStrategy;

pub(crate) use parallel::run_block as run_parallel;
pub(crate) use pool::PoolShared;
pub(crate) use serial::run_block as run_serial;
pub(crate) use worker::spawn as spawn_workers;
