//! Built-in processors: gain, delay, silence, clip player, meter tap,
//! and the record tap with its disk writer.

mod clip;
mod delay;
mod gain;
mod meter;
mod record;
mod silence;

pub use clip::ClipPlayer;
pub use delay::Delay;
pub use gain::Gain;
pub use meter::MeterTap;
pub use record::{DiskWriter, RecordStats, RecordTap, TakeFile};
pub use silence::Silence;
