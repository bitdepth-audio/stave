//! A system of MIDI devices the tests plug and unplug: the [`Opener`]
//! a [`Hub`](super::hub::Hub) is tested through, since a test machine
//! has no MIDI input and WinMM cannot publish one.

use std::sync::{Arc, Mutex, MutexGuard};

use super::hub::Opener;
use crate::named::named;
use crate::source::Source;

/// What an opener did, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Did {
    /// Opened `device` with source ID `id`.
    Opened {
        device: u32,
        id: u32,
    },
    Closed {
        device: u32,
    },
}

/// The devices plugged in, in the system's order. Clones share them.
#[derive(Clone, Default)]
pub(super) struct System(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    made: u32,
    /// Each device: a number no other device ever has, and its name.
    plugged: Vec<(u32, String)>,
    /// Devices that refuse to open (another program holds them).
    held: Vec<u32>,
    did: Vec<Did>,
}

impl System {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// Plugs a device in at `index` of the list; returns its number.
    pub(super) fn plug(&self, index: usize, name: &str) -> u32 {
        let mut state = self.state();
        state.made += 1;
        let device = state.made;
        state.plugged.insert(index, (device, name.to_string()));
        device
    }

    pub(super) fn unplug(&self, device: u32) {
        self.state().plugged.retain(|(d, _)| *d != device);
    }

    /// Whether another program holds `device`, so that it will not open.
    pub(super) fn hold(&self, device: u32, held: bool) {
        let mut state = self.state();
        state.held.retain(|d| *d != device);
        if held {
            state.held.push(device);
        }
    }

    /// The device list as `devices()` reads WinMM's.
    pub(super) fn devices(&self) -> Vec<(u32, Source)> {
        let state = self.state();
        let names = state.plugged.iter().map(|(_, n)| n.clone());
        named((0u32..).zip(names).collect())
    }

    /// What was done since the last call.
    pub(super) fn did(&self) -> Vec<Did> {
        std::mem::take(&mut self.state().did)
    }
}

/// An open device of a [`System`].
pub(super) struct Handle {
    pub(super) device: u32,
    /// Where the device was listed when it opened.
    pub(super) opened_at: u32,
    system: System,
}

impl Drop for Handle {
    fn drop(&mut self) {
        let device = self.device;
        self.system.state().did.push(Did::Closed { device });
    }
}

impl Opener for System {
    type Device = Handle;

    fn open(&self, index: u32, id: u32) -> Result<Handle, u32> {
        let mut state = self.state();
        // MMSYSERR_BADDEVICEID
        let &(device, _) = state.plugged.get(index as usize).ok_or(2u32)?;
        if state.held.contains(&device) {
            return Err(4); // MMSYSERR_ALLOCATED
        }
        state.did.push(Did::Opened { device, id });
        Ok(Handle {
            device,
            opened_at: index,
            system: self.clone(),
        })
    }

    fn index(&self, handle: &Handle) -> Option<u32> {
        let state = self.state();
        let at = state.plugged.iter().position(|(d, _)| *d == handle.device);
        at.map(|at| at as u32)
    }
}
