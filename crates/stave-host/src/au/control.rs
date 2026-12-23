//! `AuPort` — a split Audio Unit's main-thread half (parameter values,
//! `ClassInfo` state, latency and tail notifications through property
//! listeners), and the split that makes both halves.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::instance::{Instance, StateError};
use crate::realtime::{ControlPort, Controller, MidiOut, Notices, ParamInfo, Reported};

use super::ffi::*;
use super::processor::AuProcessor;
use super::unit::Unit;
use super::{AuInstance, PREFIX};

/// Flags the unit's property listener sets (from any thread).
#[derive(Default)]
struct Listened {
    latency: AtomicBool,
    tail: AtomicBool,
}

/// The properties a split unit listens to.
const LISTENED: [AudioUnitPropertyID; 2] =
    [kAudioUnitProperty_Latency, kAudioUnitProperty_TailTime];

/// The property listener: flag what changed.
///
/// # Safety
/// `refcon` is the `Listened` an [`AuPort`] registered, alive until the
/// port removes the listener.
unsafe extern "C" fn on_property(
    refcon: *mut c_void,
    _unit: AudioUnit,
    id: AudioUnitPropertyID,
    _scope: AudioUnitScope,
    _element: AudioUnitElement,
) {
    // SAFETY: the function's contract.
    let Some(flags) = (unsafe { refcon.cast::<Listened>().as_ref() }) else {
        return;
    };
    if id == kAudioUnitProperty_Latency {
        flags.latency.store(true, Ordering::Release);
    } else if id == kAudioUnitProperty_TailTime {
        flags.tail.store(true, Ordering::Release);
    }
}

/// A split Audio Unit's main-thread half.
pub struct AuPort {
    unit: Arc<Unit>,
    rate: f64,
    reported: Arc<Reported>,
    listened: Box<Listened>,
}

impl AuPort {
    fn new(unit: Arc<Unit>, rate: f64, reported: Arc<Reported>) -> Self {
        let listened = Box::<Listened>::default();
        let refcon = (&*listened as *const Listened).cast_mut().cast();
        for id in LISTENED {
            // SAFETY: a live unit; `refcon` lives in this port, which
            // removes the listener before freeing it.
            unsafe { AudioUnitAddPropertyListener(unit.0, id, on_property, refcon) };
        }
        Self {
            unit,
            rate,
            reported,
            listened,
        }
    }
}

impl Drop for AuPort {
    fn drop(&mut self) {
        let refcon = (&*self.listened as *const Listened).cast_mut().cast();
        for id in LISTENED {
            // SAFETY: the listener `new` added, on the unit this port
            // still holds alive.
            unsafe {
                AudioUnitRemovePropertyListenerWithUserData(self.unit.0, id, on_property, refcon)
            };
        }
    }
}

impl ControlPort for AuPort {
    fn value(&mut self, _: u32, info: &ParamInfo) -> f64 {
        self.unit.value(info.id.0)
    }

    fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        self.unit.save_state()
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        self.unit.load_state(bytes)
    }

    /// Listener flags, and latency and tail re-read either way (a unit
    /// need not notify).
    fn poll(&mut self) -> Notices {
        let latency_flag = self.listened.latency.swap(false, Ordering::AcqRel);
        let tail_flag = self.listened.tail.swap(false, Ordering::AcqRel);
        Notices {
            latency_changed: self.reported.set_latency(self.unit.latency(self.rate))
                || latency_flag,
            tail_changed: self.reported.set_tail(self.unit.tail(self.rate)) || tail_flag,
            ..Notices::default()
        }
    }
}

impl AuInstance {
    /// The real-time half and the main-thread half of this unit.
    pub fn split(self) -> (AuProcessor, Controller) {
        self.set_offline_render(false);
        let name = format!("{PREFIX}{}", self.component.full_name());
        let params: Arc<[ParamInfo]> = self.params().into_iter().map(ParamInfo::from).collect();
        let reported = Arc::new(Reported::new(self.latency(), self.tail()));
        let takes_notes = self.takes_notes();
        let midi2 = takes_notes && self.unit.takes_midi2();
        let controls = self.controls;
        let AuInstance {
            unit,
            layout,
            feed,
            out,
            sample_time,
            ..
        } = self;
        let processor = AuProcessor {
            unit: Arc::clone(&unit),
            layout,
            takes_notes,
            feed,
            out,
            sample_time,
            params: Arc::clone(&params),
            reported: Arc::clone(&reported),
            midi2,
            midi: if midi2 {
                MidiOut::midi2()
            } else {
                MidiOut::default()
            },
        };
        let port = AuPort::new(unit, layout.sample_rate, reported);
        let controller = match controls {
            Some(controls) => {
                Controller::new_with_controls(name, params.to_vec(), controls, Box::new(port))
            }
            None => Controller::new(name, params.to_vec(), Box::new(port)),
        };
        (processor, controller)
    }
}
