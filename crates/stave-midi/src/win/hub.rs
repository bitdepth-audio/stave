//! Keeping every input device open as they come and go.
//!
//! Lives on the input's thread (`input.rs`), which hands `sync` the
//! device list whenever it reads it. What to open and close is
//! [`hotplug::diff`]'s decision; a [`Hub`] finds where each open device
//! is now and carries the plan out through its [`Opener`], which is
//! WinMM ([`WinMm`]) outside the tests.

use std::sync::Arc;

use super::ffi::{
    midiInClose, midiInGetID, midiInOpen, midiInReset, midiInStart, Handle, CALLBACK_FUNCTION,
    NO_ERROR,
};
use super::midi_in_proc::{midi_in_proc, DeviceState};
use crate::clock::host_now;
use crate::hotplug;
use crate::port::{Deliver, Port};
use crate::registry::Sources;
use crate::source::Source;

/// How a [`Hub`] reaches the system's devices.
pub(super) trait Opener {
    /// An open, started device; dropping it closes it.
    type Device;

    /// Opens the device at `index` in the system's list; its messages
    /// carry `id` as their source. `Err` is WinMM's error code.
    fn open(&self, index: u32, id: u32) -> Result<Self::Device, u32>;

    /// Where the system lists `device` now, or `None` once it no longer
    /// has it (unplugged, though a device of the same name may be back).
    fn index(&self, device: &Self::Device) -> Option<u32>;
}

/// The open devices.
pub(super) struct Hub<O: Opener> {
    opener: O,
    open: Vec<Open<O::Device>>,
}

/// One open device: the source ID and the name it was opened under.
struct Open<D> {
    id: u32,
    name: String,
    device: D,
}

impl<O: Opener> Hub<O> {
    pub(super) fn new(opener: O) -> Self {
        Self {
            opener,
            open: Vec::new(),
        }
    }

    /// Closes the devices that left `present` and opens those not yet
    /// open. One that will not open (another program holds it and its
    /// driver is single-client) is tried again at the next sync.
    ///
    /// An open device is where the system says its handle is, not where
    /// its name was listed: two devices can share a name, and a device
    /// unplugged and replugged between two syncs lists as it did before
    /// while its handle is dead. The name is compared as well, so a
    /// handle the system places at some other device's index is not
    /// taken for that device.
    pub(super) fn sync(&mut self, present: &[(u32, Source)]) {
        let listed: Vec<(u32, u32)> = present.iter().map(|(i, s)| (*i, s.id)).collect();
        let connected: Vec<(Option<u32>, u32)> = self
            .open
            .iter()
            .map(|open| {
                let at = self.opener.index(&open.device).filter(|at| {
                    present
                        .iter()
                        .any(|(index, source)| index == at && source.name == open.name)
                });
                (at, open.id)
            })
            .collect();
        let plan = hotplug::diff(&listed, &connected);
        // Closed first: a single-client driver frees the device for the
        // open that follows.
        for &n in plan.close.iter().rev() {
            self.open.remove(n);
        }
        for (n, id) in plan.open {
            let (index, source) = &present[n];
            if let Ok(device) = self.opener.open(*index, id) {
                self.open.push(Open {
                    id,
                    name: source.name.clone(),
                    device,
                });
            }
        }
    }
}

/// WinMM, delivering to one port; its sources' readings are the
/// input's registry's.
pub(super) struct WinMm {
    port: Arc<Port<Deliver>>,
    sources: Arc<Sources>,
}

impl WinMm {
    pub(super) fn new(port: Port<Deliver>, sources: Arc<Sources>) -> Self {
        Self {
            port: Arc::new(port),
            sources,
        }
    }
}

impl Opener for WinMm {
    type Device = Device;

    fn open(&self, index: u32, id: u32) -> Result<Device, u32> {
        Device::open(index, id, self.port.clone(), &self.sources)
    }

    fn index(&self, device: &Device) -> Option<u32> {
        let mut index = 0;
        // SAFETY: `handle` is open; `index` is a valid out-pointer.
        let status = unsafe { midiInGetID(device.handle, &mut index) };
        (status == NO_ERROR).then_some(index)
    }
}

/// One started input device; dropping it stops and closes it, and its
/// source is no longer connected.
pub(super) struct Device {
    handle: Handle,
    state: *mut DeviceState,
    id: u32,
    sources: Arc<Sources>,
}

impl Device {
    /// Opens and starts device `index` as source `id` of `sources`, or
    /// returns WinMM's error code.
    fn open(
        index: u32,
        id: u32,
        port: Arc<Port<Deliver>>,
        sources: &Arc<Sources>,
    ) -> Result<Device, u32> {
        let source = sources.connect(id);
        let state = Box::into_raw(Box::new(DeviceState::new(source, port)));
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
        if status != NO_ERROR {
            // SAFETY: no handle refers to `state`; it is freed once.
            drop(unsafe { Box::from_raw(state) });
            sources.disconnect(id);
            return Err(status);
        }
        let device = Device {
            handle,
            state,
            id,
            sources: sources.clone(),
        };
        // SAFETY: `state` is live. No callback runs yet (the device is
        // not started), and both sides only touch its atomics.
        unsafe { (*state).started(host_now()) };
        // SAFETY: `handle` is open.
        match unsafe { midiInStart(handle) } {
            NO_ERROR => Ok(device),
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
        self.sources.disconnect(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::{Did, Handle, System};
    use super::*;
    use crate::named::named;
    use crate::port::collect;

    /// An index no machine has a device at (and not `MIDI_MAPPER`, -1).
    const ABSENT: u32 = 1 << 20;

    /// The ID `named` lists the `nth` device called `name` under.
    fn listed(name: &str, nth: usize) -> u32 {
        named(vec![((), name.to_string()); nth + 1])[nth].1.id
    }

    /// The open devices as (device, source ID), in opening order.
    fn open(hub: &Hub<System>) -> Vec<(u32, u32)> {
        hub.open.iter().map(|o| (o.device.device, o.id)).collect()
    }

    #[test]
    fn a_device_that_is_gone_does_not_open() {
        let (port, _collected) = collect::port();
        // MMSYSERR_BADDEVICEID
        assert_eq!(
            Device::open(ABSENT, 1, Arc::new(port), &Arc::default()).err(),
            Some(2)
        );
    }

    #[test]
    fn sync_keeps_trying_a_device_it_cannot_open() {
        let (port, collected) = collect::port();
        let mut hub = Hub::new(WinMm::new(port, Arc::default()));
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
        assert_eq!(collected.lost(), 0);
    }

    #[test]
    fn a_device_another_program_holds_opens_once_it_is_free() {
        let system = System::default();
        let keys = system.plug(0, "Keys");
        system.hold(keys, true);
        let mut hub = Hub::new(system.clone());
        hub.sync(&system.devices());
        hub.sync(&system.devices());
        assert_eq!(system.did(), []);
        system.hold(keys, false);
        hub.sync(&system.devices());
        let id = listed("Keys", 0);
        assert_eq!(system.did(), [Did::Opened { device: keys, id }]);
        // Open now: further syncs leave it alone.
        hub.sync(&system.devices());
        assert_eq!(system.did(), []);
    }

    #[test]
    fn same_named_devices_open_apart_and_closing_the_hub_closes_them() {
        let system = System::default();
        let (a, keys, b) = (
            system.plug(0, "Pad"),
            system.plug(1, "Keys"),
            system.plug(2, "Pad"),
        );
        let mut hub = Hub::new(system.clone());
        hub.sync(&system.devices());
        assert_eq!(
            open(&hub),
            [
                (a, listed("Pad", 0)),
                (keys, listed("Keys", 0)),
                (b, listed("Pad", 1))
            ]
        );
        system.did();
        drop(hub);
        let mut closed = system.did();
        closed.sort_by_key(|did| match did {
            Did::Closed { device } | Did::Opened { device, .. } => *device,
        });
        assert_eq!(
            closed,
            [a, keys, b].map(|device| Did::Closed { device }),
            "each open device closes exactly once"
        );
    }

    #[test]
    fn unplugging_the_first_of_two_same_named_devices_leaves_the_other_open() {
        let system = System::default();
        let (first, second) = (system.plug(0, "Pad"), system.plug(1, "Pad"));
        let mut hub = Hub::new(system.clone());
        hub.sync(&system.devices());
        system.did();
        system.unplug(first);
        // The survivor now lists exactly as the unplugged one did.
        assert_eq!(system.devices()[0].1.id, listed("Pad", 0));
        hub.sync(&system.devices());
        // The dead handle is closed; the live one is neither closed nor
        // reopened, and its messages keep their source ID.
        assert_eq!(system.did(), [Did::Closed { device: first }]);
        assert_eq!(open(&hub), [(second, listed("Pad", 1))]);
        // A third "Pad" lists after the survivor, under the ID the
        // survivor holds: it gets one no open device has.
        let third = system.plug(1, "Pad");
        hub.sync(&system.devices());
        let id = listed("Pad", 2);
        assert_eq!(system.did(), [Did::Opened { device: third, id }]);
        assert_eq!(open(&hub), [(second, listed("Pad", 1)), (third, id)]);
    }

    #[test]
    fn a_device_replugged_between_two_syncs_is_reopened() {
        let system = System::default();
        let (keys, old) = (system.plug(0, "Keys"), system.plug(1, "Pad"));
        let mut hub = Hub::new(system.clone());
        hub.sync(&system.devices());
        system.did();
        let before = system.devices();
        system.unplug(old);
        let new = system.plug(1, "Pad");
        // The list reads as it did, though the open handle is dead.
        assert_eq!(system.devices(), before);
        hub.sync(&system.devices());
        let id = listed("Pad", 0);
        assert_eq!(
            system.did(),
            [Did::Closed { device: old }, Did::Opened { device: new, id }]
        );
        assert_eq!(open(&hub), [(keys, listed("Keys", 0)), (new, id)]);
    }

    #[test]
    fn a_device_whose_index_shifts_stays_open() {
        let system = System::default();
        let (keys, pad) = (system.plug(0, "Keys"), system.plug(1, "Pad"));
        let mut hub = Hub::new(system.clone());
        hub.sync(&system.devices());
        system.did();
        // Down: an earlier device leaves.
        system.unplug(keys);
        hub.sync(&system.devices());
        assert_eq!(system.did(), [Did::Closed { device: keys }]);
        // Up: two devices arrive before it.
        let (drums, keys) = (system.plug(0, "Drums"), system.plug(0, "Keys"));
        hub.sync(&system.devices());
        assert_eq!(
            system.did(),
            [
                Did::Opened {
                    device: keys,
                    id: listed("Keys", 0)
                },
                Did::Opened {
                    device: drums,
                    id: listed("Drums", 0)
                },
            ]
        );
        assert_eq!(open(&hub)[0], (pad, listed("Pad", 0)));
    }

    /// A system that does not follow its handles: it reports each at
    /// the index it was opened at, whatever is there now.
    struct Stuck(System);

    impl Opener for Stuck {
        type Device = Handle;

        fn open(&self, index: u32, id: u32) -> Result<Handle, u32> {
            self.0.open(index, id)
        }

        fn index(&self, handle: &Handle) -> Option<u32> {
            Some(handle.opened_at)
        }
    }

    #[test]
    fn a_handle_placed_at_another_devices_index_is_not_taken_for_it() {
        let system = System::default();
        let (keys, pad) = (system.plug(0, "Keys"), system.plug(1, "Pad"));
        let mut hub = Hub::new(Stuck(system.clone()));
        hub.sync(&system.devices());
        system.did();
        system.unplug(keys);
        hub.sync(&system.devices());
        // The dead "Keys" handle is reported at index 0, where "Pad"
        // now is: it is closed, not kept as that device. "Pad", which
        // the system reports at an index that is gone, is reopened.
        let id = listed("Pad", 0);
        assert_eq!(
            system.did(),
            [
                Did::Closed { device: pad },
                Did::Closed { device: keys },
                Did::Opened { device: pad, id }
            ]
        );
    }

    #[test]
    #[ignore = "needs a connected MIDI input device: with none nothing is opened"]
    fn every_listed_device_opens_starts_and_closes() {
        // The real open, start, reset and close of each device, and the
        // system's own account of where each open handle is. A device
        // another program holds may refuse (MMSYSERR_ALLOCATED, 4) and
        // nothing else.
        let (port, _collected) = collect::port();
        let winmm = WinMm::new(port, Arc::default());
        let listed = super::super::devices::devices();
        assert!(!listed.is_empty(), "no MIDI input device is connected");
        for (index, source) in listed {
            match winmm.open(index, source.id) {
                Ok(device) => assert_eq!(winmm.index(&device), Some(index), "{}", source.name),
                Err(status) => assert_eq!(status, 4, "{}", source.name),
            }
        }
    }
}
