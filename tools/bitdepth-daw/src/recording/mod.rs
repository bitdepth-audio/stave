//! Keeping a recording safe: the disk space a take needs (`space`), the
//! note that a take is being written, so one a crash interrupted is found
//! and put on the timeline (`marker`), and what Bloom says when a take had
//! to stop on its own (`stop`).

pub mod marker;
pub mod space;
pub mod stop;
