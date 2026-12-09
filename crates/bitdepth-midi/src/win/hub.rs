//! Keeping every input device open as they come and go.
//!
//! Lives on the input's thread (`input.rs`), which hands `sync` the
//! device list whenever it reads it.

use std::sync::Arc;

use windows_sys::Win32::Media::Audio::{
    midiInClose, midiInOpen, midiInReset, midiInStart, CALLBACK_FUNCTION, HMIDIIN,
};
use windows_sys::Win32::Media::MMSYSERR_NOERROR;

use super::midi_in_proc::{midi_in_proc, DeviceState, PortState};
use crate::channel::Sink;
use crate::clock::host_now;
use crate::source::Source;

/// The open devices and the ring they push to.
pub(super) struct Hub {
    port: Arc<PortState>,
    open: Vec<Device>,
}

impl Hub {
    pub(super) fn new(sink: Sink) -> Self {
        Self {
            port: Arc::new(PortState::new(sink)),
            open: Vec::new(),
        }
    }

    /// Closes devices that left `present` and opens those not yet open.
    /// One that will not open (another program holds it and its driver
    /// is single-client) is tried again at the next sync.
    pub(super) fn sync(&mut self, present: &[(u32, Source)]) {
        self.open
            .retain(|d| present.iter().any(|(_, s)| s.id == d.id));
        for (index, source) in present {
            if self.open.iter().any(|d| d.id == source.id) {
                continue;
            }
            if let Ok(device) = Device::open(*index, source.id, self.port.clone()) {
                self.open.push(device);
            }
        }
    }
}

/// One started input device; dropping it stops and closes it.
struct Device {
    id: u32,
    handle: HMIDIIN,
    state: *mut DeviceState,
}

impl Device {
    /// Opens and starts device `index`, or returns WinMM's error code.
    fn open(index: u32, id: u32, port: Arc<PortState>) -> Result<Device, u32> {
        let state = Box::into_raw(Box::new(DeviceState::new(id, port)));
        let mut handle = std::ptr::null_mut();
        // SAFETY: `handle` is a valid out-pointer; `midi_in_proc` has the
        // `MidiInProc` signature and `state` outlives the handle (freed
        // in `drop`, after closing).
        let status = unsafe {
            midiInOpen(
                &mut handle,
                index,
                midi_in_proc as *const () as usize,
                state as usize,
                CALLBACK_FUNCTION,
            )
        };
        if status != MMSYSERR_NOERROR {
            // SAFETY: no handle refers to `state`; it is freed once.
            drop(unsafe { Box::from_raw(state) });
            return Err(status);
        }
        let device = Device { id, handle, state };
        // SAFETY: `state` is live; the callback only reads it.
        unsafe { (*state).started(host_now()) };
        // SAFETY: `handle` is open.
        match unsafe { midiInStart(handle) } {
            MMSYSERR_NOERROR => Ok(device),
            status => Err(status),
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: `handle` is open and closed once. Reset stops input;
        // close returns once the driver has made its last callback, so
        // nothing refers to `state` when it is freed.
        unsafe {
            midiInReset(self.handle);
            midiInClose(self.handle);
            drop(Box::from_raw(self.state));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::channel;

    /// An index no machine has a device at (and not `MIDI_MAPPER`, -1).
    const ABSENT: u32 = 1 << 20;

    #[test]
    fn a_device_that_is_gone_does_not_open() {
        let (sink, _rx) = channel();
        let port = Arc::new(PortState::new(sink));
        // MMSYSERR_BADDEVICEID
        assert_eq!(Device::open(ABSENT, 1, port).err(), Some(2));
    }

    #[test]
    fn sync_keeps_trying_a_device_it_cannot_open() {
        let (sink, rx) = channel();
        let mut hub = Hub::new(sink);
        let listed = [(
            ABSENT,
            Source {
                id: 1,
                name: "gone between the listing and the open".into(),
            },
        )];
        hub.sync(&listed);
        hub.sync(&listed);
        assert!(hub.open.is_empty());
        hub.sync(&[]);
        assert_eq!(rx.dropped(), 0);
    }

    #[test]
    fn every_listed_device_opens_starts_and_closes() {
        // Vacuous on a machine with no MIDI input; with devices, the
        // real open, start, reset and close of each. A device another
        // program holds may refuse (MMSYSERR_ALLOCATED, 4) and nothing else.
        let (sink, _rx) = channel();
        let port = Arc::new(PortState::new(sink));
        for (index, source) in super::super::devices::devices() {
            match Device::open(index, source.id, port.clone()) {
                Ok(device) => drop(device),
                Err(status) => assert_eq!(status, 4, "{}", source.name),
            }
        }
    }
}
