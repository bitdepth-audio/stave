//! [`Input`]: every WinMM input device, opened and started.
//!
//! Hot-plug: WinMM notifies of device changes only through a window's
//! `WM_DEVICECHANGE`, so the input's thread reads the device list every
//! [`POLL`] and syncs the hub to it. A keyboard plugged in is heard
//! within that time; the read is two cheap calls per device.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use super::devices::devices;
use super::hub::{Hub, WinMm};
use crate::channel::{channel, Receiver};
use crate::clock::host_now;

/// How often the device list is read.
const POLL: Duration = Duration::from_secs(1);

/// Live MIDI input from every device. Dropping it closes them and stops
/// delivery; the [`Receiver`] then just stays empty.
pub struct Input {
    /// Dropped to stop the thread: it wakes at once on the disconnect.
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    /// Opens every current device, and follows hot-plug from then on.
    pub fn open() -> Result<(Input, Receiver), String> {
        // The callbacks stamp against the clock's epoch: set it here,
        // not on a driver thread.
        host_now();
        let (sink, receiver) = channel();
        let (stop, stopped) = mpsc::channel::<()>();
        let (opened, ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("bitdepth-midi".into())
            .spawn(move || {
                // The hub lives and dies here: device handles stay on
                // one thread.
                let mut hub = Hub::new(WinMm::new(sink));
                hub.sync(&devices());
                let _ = opened.send(());
                while stopped.recv_timeout(POLL) == Err(RecvTimeoutError::Timeout) {
                    hub.sync(&devices());
                }
            })
            .map_err(|e| format!("spawning the MIDI thread: {e}"))?;
        ready
            .recv()
            .map_err(|_| "the MIDI thread exited during setup".to_string())?;
        Ok((
            Input {
                stop: Some(stop),
                thread: Some(thread),
            },
            receiver,
        ))
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn opens_and_closes_without_waiting_for_the_poll() {
        let began = Instant::now();
        for _ in 0..3 {
            let (input, mut rx) = Input::open().expect("open input");
            rx.drain(|_| {});
            assert_eq!(rx.dropped(), 0);
            drop(input);
        }
        // Three opens and closes; a close that waited out its poll would
        // take a second each.
        assert!(began.elapsed() < POLL, "{:?}", began.elapsed());
    }

    #[test]
    fn stays_open_across_device_list_reads() {
        let (input, rx) = Input::open().expect("open input");
        std::thread::sleep(POLL + POLL / 2);
        assert_eq!(rx.dropped(), 0);
        drop(input);
    }
}
