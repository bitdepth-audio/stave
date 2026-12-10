//! Testing stave code: the harness that drives a `stave::Plugin` in-process,
//! the checks every plugin mounts (validation, face bindings,
//! no-alloc, perf, stability), and — under `tests/` — the conformance
//! suites behind stave-dsp's quality claims. Measurement itself lives in
//! `stave-measure`.
//!
//!   - `plugin_checks!` every check a plugin owes, from one line
//!   - `harness`        drive a `Plugin` in-process (no FFI)
//!   - `checks`         host behaviour: block sizes, rates, cycles, automation, state
//!   - `characterise`   a circuit's characterisation matrix against its reference (DSP.md R17)
//!   - `corpus`         reference program material by role from the sample library (DSP.md R22, C13)
//!   - `validation`     stave-host's validation suite on a linked plugin
//!   - `face`           drive a face as a person would (`FaceDriver`), its laws
//!   - `instance`       the harness as a stave-host `Instance` (T1)
//!   - `image`          golden pictures: compare a canvas within a tolerance
//!   - `library`        every catalogued stage as one list, for a law or a sweep over all of them (DSP.md R6)
//!   - `no_alloc`       no allocation on the audio thread
//!   - `perf`           the perf check against a plugin's CPU budget
//!   - `reference`      a model against ngspice, a solved reference or a datasheet curve, within a budget
//!   - `solver_fuzz`    the circuit solvers under drawn parts and hot input (DSP.md R7)
//!   - `stability`      no pumping, no runaway energy

#![forbid(unsafe_code)]
#![deny(rust_2018_idioms)]

pub mod characterise;
pub mod checks;
pub mod corpus;
pub mod expression;
pub mod face;
pub mod golden;
pub mod harness;
pub mod image;
pub mod instance;
pub mod library;
pub mod linked;
pub mod no_alloc;
pub mod perf;
pub mod plugin_checks;
pub mod reference;
pub mod sha256;
pub mod solver_fuzz;
pub mod stability;
pub mod validation;

pub use face::FaceDriver;

#[doc(hidden)]
pub use assert_no_alloc as __alloc;
pub use harness::{change, HarnessBuilder, PluginHarness};
#[doc(hidden)]
pub use stave as __stave;
#[doc(hidden)]
pub use stave_host as __host;

pub use stability::{
    assert_no_pump, energy_trend, resonant_tone, StabilityConfig, StabilityReport,
};
