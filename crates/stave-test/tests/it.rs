//! The conformance suites as one test binary: every file beside this one
//! is a module of it, so the crate and its dependencies are linked once
//! and not once per file. Run one file's tests with its module as the
//! filter: `cargo test -p stave-test --test it characterise::`.
//!
//! Three files stay binaries of their own (Cargo.toml): `rate_range.rs`
//! and `framework_no_alloc.rs` each install a global allocator, and
//! `characterise_t1.rs` is partitioned by name in CI.

mod bench;
mod circuits;

mod adaa_matches_ngspice;
mod bbd_matches_ngspice;
mod binding_continuity;
mod binding_zipper;
mod block_models;
mod capacitance_matches_ngspice;
mod cathode_bias_matches_ngspice;
mod chain_conformance;
mod characterise;
mod checks_catch;
mod classics_match_ngspice;
mod controls_match_datasheet;
mod converters_match_theory;
mod coupler_conformance;
mod dc_sweeps_match_ngspice;
mod design_fit;
mod design_studies;
mod dk_matches_ngspice;
mod dynamics_conformance;
mod face_laws;
mod feedback_conformance;
mod filters_match_ngspice;
mod fingerprints;
mod fit_datasheet;
mod golden;
mod kernels;
mod kicad_import;
mod linear_decks_match_ngspice;
mod matches_datasheet;
mod matches_ngspice;
mod matches_reference;
mod motion_conformance;
mod netlist_decks;
mod noise_matches_theory;
mod oversampler_conformance;
mod param_less;
mod param_zipper;
mod perf_budget;
mod photocell_matches_datasheet;
mod plate_matches_reference;
mod program_material_c13;
mod program_material_h;
mod rate_contract;
mod rotary_matches_reference;
mod shelf_conformance;
mod shipping_cost;
mod shipping_rate;
mod silk_atlas;
mod solver_conformance;
mod solver_fuzz;
mod solver_taps;
mod speaker_matches_datasheet;
mod stage_laws;
mod tape_matches_reference;
mod transistors_match_ngspice;
mod variable_parts;
mod zipper_conformance;
