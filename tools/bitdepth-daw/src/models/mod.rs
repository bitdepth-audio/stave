//! Amp models: Neural Amp Modeler (`.nam`) and Replica
//! (`.replica.json`) files, played through Bitdepth's Replica plugin.
//!
//! ```text
//! header.rs   a model file's JSON members, read without its weights
//! meta.rs     ModelMeta — name, network, rate, gear, ESR; the browser's groups
//! library.rs  where Bloom looks for models, and the listing
//! ir.rs       impulse responses: telling one from a sample, the captures' IRs
//! replica.rs  which plugin and inserts are Replica, the chunk that loads a file
//! ```
//!
//! The studio side (adding Replica with a model, the queue that reaches a
//! loaded Replica on the main thread) is `studio/amp.rs`; the browser's
//! Amp models place is `browser/models.rs`.

pub mod header;
pub mod ir;
pub mod library;
pub mod meta;
pub mod replica;

pub use library::{is_model_file, Listing};
pub use meta::ModelMeta;
