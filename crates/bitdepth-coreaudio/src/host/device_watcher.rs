//! System-wide device notifications, by looking: the hosts' own
//! notifications are not reachable through cpal, so a thread compares
//! the device list and the default devices every `PERIOD`.

use super::devices::{census, Census};
use crate::device_event::{DeviceEvent, EventQueue};
use crate::error::Result;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// How often the watcher looks. Listing ALSA devices opens each one, so
/// this is not faster.
const PERIOD: Duration = Duration::from_secs(2);

/// Watches for device-list and default-device changes while it lives and
/// queues them as [`DeviceEvent`]s for [`DeviceWatcher::poll`]. Polling
/// never blocks or locks, so a UI thread can call it every frame.
pub struct DeviceWatcher {
    events: Arc<EventQueue>,
    /// Dropping this stops the thread.
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Queue what differs between two looks.
fn report(before: &Census, after: &Census, events: &EventQueue) {
    let changes = [
        (before.0 != after.0, DeviceEvent::DevicesChanged),
        (before.1 != after.1, DeviceEvent::DefaultInputChanged),
        (before.2 != after.2, DeviceEvent::DefaultOutputChanged),
    ];
    for (changed, event) in changes {
        if changed {
            events.push(event);
        }
    }
}

impl DeviceWatcher {
    /// Start watching. Changes are noticed up to `PERIOD` late; a look
    /// that fails (the host cannot list devices) is skipped.
    pub fn new() -> Result<Self> {
        let events = Arc::new(EventQueue::default());
        let (stop, stopped) = mpsc::channel::<()>();
        let queue = events.clone();
        let thread = std::thread::Builder::new()
            .name("bitdepth-device-watcher".into())
            .spawn(move || {
                let mut last = census().ok();
                while stopped.recv_timeout(PERIOD) == Err(RecvTimeoutError::Timeout) {
                    let Ok(now) = census() else { continue };
                    if let Some(before) = &last {
                        report(before, &now, &queue);
                    }
                    last = Some(now);
                }
            })
            .map_err(|e| super::devices::failed("spawn the device watcher", e))?;
        Ok(Self {
            events,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// The oldest event not yet polled.
    pub fn poll(&self) -> Option<DeviceEvent> {
        self.events.pop()
    }

    /// Events dropped because the queue filled up between polls.
    pub fn dropped(&self) -> u64 {
        self.events.dropped()
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_what_differs() {
        let events = EventQueue::default();
        let before: Census = (vec!["a".into()], None, Some("a".into()));
        report(&before, &before, &events);
        assert_eq!(events.pop(), None);
        let after: Census = (vec!["a".into(), "b".into()], None, Some("b".into()));
        report(&before, &after, &events);
        assert_eq!(events.pop(), Some(DeviceEvent::DevicesChanged));
        assert_eq!(events.pop(), Some(DeviceEvent::DefaultOutputChanged));
        assert_eq!(events.pop(), None);
    }

    #[test]
    fn starts_and_stops() {
        let watcher = DeviceWatcher::new().unwrap();
        assert_eq!(watcher.dropped(), 0);
    }
}
