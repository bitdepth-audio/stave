//! Windows and Linux: the same API on cpal's hosts (WASAPI shared mode,
//! ALSA). What each item means here:
//!
//! - **Devices.** A [`DeviceId`](crate::DeviceId) is a number this
//!   process gives a device the first time it sees it, valid for the
//!   process's life. `uid` is the device's name (numbered from the second
//!   of a name), which is all cpal gives that survives a restart: two
//!   identical interfaces can swap uids between runs. A WASAPI endpoint
//!   is an input or an output, never both; an ALSA name can be both.
//! - **Blocks.** The stream asks for `buffer_frames`; the host runs at
//!   what it likes (WASAPI shared mode: the mixer's period, usually 10
//!   ms). The callback gets each device block in pieces of at most
//!   `buffer_frames`, so it sees 1..=`buffer_frames` frames per call.
//! - **Duplex.** There are no duplex streams: input is a second stream
//!   whose samples cross to the render callback through a lock-free ring
//!   (`bridge`), same device or not. With two devices nothing corrects
//!   their clocks' drift; the ring running dry or over is an overload.
//! - **Overloads** count device blocks the callback took longer than
//!   their own duration to fill, the ring's underruns and overruns, and
//!   stream errors. A dropout the host hides (WASAPI reports none, and
//!   cpal 0.15 recovers from an ALSA xrun without reporting it) is seen
//!   only if the callback itself was late.
//! - **Latency** is measured once, from each direction's first block
//!   (`open` waits for them, and fails if a direction delivers none),
//!   and is that for the life of the stream, as on macOS: a recording is
//!   placed by one offset, and the bridge holds the ring at the cushion
//!   it measured. `buffer` is the device's first block, `device` what
//!   the host's timestamps add to it, `safety_offset` the ring's cushion
//!   (input only), `stream` 0. WASAPI's mixer and the hardware behind
//!   either host are not included: cpal does not report them.
//! - **Timestamps.** `sample_time` counts frames since the stream
//!   opened. `host_time` is when the callback was given the device
//!   block, moved on by each piece's place in the block; the output's
//!   adds the delay the host reports. The input's is the callback's:
//!   the bridge does not carry capture times across.
//! - **Loss.** A stream reports its device gone when the host's stream
//!   reports an error it does not recover from. The watcher compares the
//!   device list every two seconds. A rate change made elsewhere is not
//!   noticed.
//! - **Realtime.** No workgroups and no time-constraint policy. The
//!   stream's callback threads (in their first block) and each engine
//!   worker ([`Stream::worker_setup`]) ask for the host's realtime
//!   priority (`realtime`: MMCSS "Pro Audio" on Windows, `SCHED_FIFO` on
//!   Linux) and keep it until they exit. A thread that is refused runs
//!   on at normal priority; [`current_worker_status`] on that thread
//!   says which happened.

mod bridge;
#[cfg(windows)]
mod com;
mod device_watcher;
mod devices;
mod host_time;
mod negotiate;
mod realtime;
mod registry;
mod render;
mod ring;
mod shared;
mod stream;

pub use crate::no_workgroup::{set_time_constraint, JoinToken, Workgroup};
pub use device_watcher::DeviceWatcher;
pub use devices::{default_device, device_alive, devices};
pub use host_time::{host_time_now, host_time_to_nanos};
pub use realtime::{current_worker_status, set_realtime_policy};
pub use stream::Stream;
