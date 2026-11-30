//! Graph model and compiler: `GraphDesc` in, `Schedule` out, off the audio thread.

mod alloc;
mod assemble;
mod cluster;
mod compile;
mod desc;
mod error;
mod layout;
mod lower;
mod pdc;
mod topo;
mod validate;

pub use compile::{compile, CompileEnv, CompileReport, Compiled};
pub use desc::{Edge, GraphDesc, NodeDesc, NodeId};
pub use error::CompileError;
pub use layout::Layout;
