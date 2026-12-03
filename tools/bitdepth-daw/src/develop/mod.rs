//! Plugin development inside Bloom: edit a Bitdepth plugin in the
//! stave-plugins checkout, then Rebuild & reload it on its track with the
//! session playing and its state kept; validate and bench it with the
//! framework's tools; read every insert's latency. See
//! docs/plugin-development.md for the design.
//!
//! ```text
//! settings.rs   where the checkouts are, where builds run (in prefs)
//! checkout.rs   the stave-plugins checkout: crates, bundle names, linked?
//! job.rs        a job: steps run on a thread, output streamed to a log
//! desk.rs       this run's jobs; finished builds handed to the studio
//! build.rs      Rebuild: cargo + make_bundle, here or on the build host
//! install.rs    install a build; the numbered copy Bloom loads it from
//! checks.rs     stave validate / stave bench, and their summaries
//! api.rs        /api/develop/…
//! window.rs     the Develop window
//! ```
//!
//! The studio side (which inserts, starting jobs, loading finished
//! builds) is `studio/develop.rs`; the in-place reload is
//! `studio/reload.rs`.

pub mod api;
pub mod build;
pub mod checkout;
pub mod checks;
pub mod desk;
pub mod install;
pub mod job;
pub mod settings;
pub mod window;
