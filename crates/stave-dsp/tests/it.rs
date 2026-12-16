//! The integration tests as one test binary: every file beside this one
//! is a module of it, so the crate and its dependencies are linked once
//! and not once per file. Run one file's tests with its module as the
//! filter: `cargo test -p stave-dsp --test it stft::`.
//!
//! `datasheet.rs` stays a binary of its own (Cargo.toml): the scripts
//! that time every stage run it by name.
//!
//! The binary's allocator counts, for the no-allocation tests
//! (`learned_no_alloc.rs`, `realtime_effects.rs`): only on the thread
//! inside an `allocations_in`, so every other test runs on the system
//! allocator unchanged.

#[global_allocator]
static ALLOCATOR: stave_alloc_count::Counting = stave_alloc_count::Counting;

mod aliasing_budgets;
mod block_api;
mod codegen;
mod convolver_crossfade;
mod convolver_properties;
mod fft_properties;
mod fir_design;
mod impulse_response;
mod kernel_properties;
mod learned_no_alloc;
mod learned_rates;
mod minblep_tables;
mod nam_parity;
mod nan_recovery;
mod realtime_effects;
mod sample_rate_range;
mod stft;
mod tail_properties;
mod voice_properties;
