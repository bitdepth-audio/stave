//! System-wide device notifications: the device list and the default
//! input and output.

use super::ffi::hal::*;
use super::listener::PropertyListener;
use crate::device_event::{DeviceEvent, EventQueue};
use crate::error::Result;
use std::sync::Arc;

/// Listens for device-list and default-device changes while it lives and
/// queues them as [`DeviceEvent`]s for [`DeviceWatcher::poll`]. Polling
/// never blocks or locks, so a UI thread can call it every frame.
pub struct DeviceWatcher {
    events: Arc<EventQueue>,
    _listeners: [PropertyListener; 3],
}

impl DeviceWatcher {
    /// Start listening.
    pub fn new() -> Result<Self> {
        let events = Arc::new(EventQueue::default());
        let on = |selector, event, call| {
            let q = events.clone();
            PropertyListener::add(
                kAudioObjectSystemObject,
                selector,
                move |_, _| q.push(event),
                call,
            )
        };
        let listeners = [
            on(
                kAudioHardwarePropertyDevices,
                DeviceEvent::DevicesChanged,
                "AudioObjectAddPropertyListener(kAudioHardwarePropertyDevices)",
            )?,
            on(
                kAudioHardwarePropertyDefaultInputDevice,
                DeviceEvent::DefaultInputChanged,
                "AudioObjectAddPropertyListener(kAudioHardwarePropertyDefaultInputDevice)",
            )?,
            on(
                kAudioHardwarePropertyDefaultOutputDevice,
                DeviceEvent::DefaultOutputChanged,
                "AudioObjectAddPropertyListener(kAudioHardwarePropertyDefaultOutputDevice)",
            )?,
        ];
        Ok(Self {
            events,
            _listeners: listeners,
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
