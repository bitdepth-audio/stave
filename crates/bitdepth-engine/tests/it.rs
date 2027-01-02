//! The engine's integration tests as one test binary: every file beside
//! this one is a module of it, so the crate and its dependencies are
//! linked once and not once per file. Run one file's tests with its
//! module as the filter: `cargo test -p bitdepth-engine --test it pdc::`.
//!
//! `no_alloc_workers.rs` stays a binary of its own (Cargo.toml): its
//! allocator counts every thread of the process.

use assert_no_alloc::AllocDisabler;

/// What `assert_no_alloc` checks against. It refuses only on a thread
/// inside an `assert_no_alloc` call, so the tests that do not use it run
/// beside the ones that do.
#[global_allocator]
static A: AllocDisabler = AllocDisabler;

mod common;

mod automation_concurrency;
mod automation_cost;
mod automation_curve;
mod automation_engine;
mod automation_no_alloc;
mod automation_render;
mod clock;
mod compile;
mod fan_out;
mod fault;
mod ftz;
mod hardware;
mod hardware_host;
mod hardware_host_realtime;
mod harmony;
mod idle;
mod no_alloc;
mod non_finite;
mod parallel;
mod park;
mod pdc;
mod recompile;
mod reconfigure;
mod record_failure;
mod reset;
mod swap;
mod transport_loop;
mod transport_loop_no_alloc;
