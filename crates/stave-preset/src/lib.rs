//! Portable readers and writers for plugin preset files: Steinberg's
//! `.vstpreset` (with its `Info` metadata), VST2 `.fxp`/`.fxb`, and the
//! class-id rule that ties a VST2 preset to the VST3 plugin replacing it.
//!
//! No hosting and no unsafe code: stave-host, stave-clap's preset
//! discovery and Bloom's preset browser all read through this crate.
//! Every input is untrusted. Lengths are capped before allocation, a
//! malformed file is a typed [`Error`], and nothing panics (the
//! mutational tests and `fuzz/fuzz_targets/preset_parse.rs` hold that).

mod class_id;
mod fxp;
mod info;
mod vstpreset;

pub use class_id::ClassId;
pub use fxp::{vstw_wrap, FxData, FxPreset, FxProgram};
pub use info::MetaInfo;
pub use vstpreset::{Chunk, VstPreset};

/// The largest preset file any reader accepts. Real presets are
/// kilobytes; sampler presets with embedded audio reach megabytes.
pub const MAX_FILE: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("not a {0} file")]
    BadMagic(&'static str),
    #[error("the file is truncated")]
    Truncated,
    #[error("the file is larger than the {MAX_FILE} byte limit")]
    TooLarge,
    #[error("unsupported {0} version {1}")]
    UnsupportedVersion(&'static str, u32),
    #[error("the VST3 class id is not 32 hex digits")]
    InvalidClassId,
    #[error("the file declares {0} entries; at most {1} are allowed")]
    TooMany(u64, usize),
    #[error("a chunk lies outside the file")]
    OutOfBounds,
    #[error("the Info chunk is not UTF-8 XML")]
    BadInfo,
}
