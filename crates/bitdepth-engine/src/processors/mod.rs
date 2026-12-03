//! Built-in processors: gain, sum, delay, silence, clip player, meter tap,
//! and the record tap with its disk writer.

mod clip;
mod delay;
mod gain;
mod meter;
mod record;
mod silence;
mod sum;

pub use clip::ClipPlayer;
pub use delay::Delay;
pub use gain::Gain;
pub use meter::MeterTap;
pub use record::{
    repair_take, DiskWriter, RecordStats, RecordTap, SpaceGuard, TakeEnd, TakeFile, TakeOpen,
    TakeOptions, TakeSink, TakeStop,
};
pub use silence::Silence;
pub use sum::Sum;
