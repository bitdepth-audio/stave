//! Built-in processors: gain, delay, meter tap, and the record tap with
//! its disk writer.

mod delay;
mod gain;
mod meter;
mod record;

pub use delay::Delay;
pub use gain::Gain;
pub use meter::MeterTap;
pub use record::{DiskWriter, RecordStats, RecordTap, TakeFile};
