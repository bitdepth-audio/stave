//! `Unit` — one opened Audio Unit instance, disposed when the last owner
//! lets go (an [`AuInstance`](super::AuInstance), or a split unit's two
//! halves), and the property and state calls every owner shares.

use std::ptr;

use crate::instance::{StateError, Tail};

use super::ffi::*;

pub(super) struct Unit(pub AudioUnit);

// SAFETY: an AU v2 instance has no thread affinity; its owners call it
// one at a time per role (AudioUnitRender on the audio thread; properties,
// parameters and state on the main thread, which AU v2 allows while it
// runs).
unsafe impl Send for Unit {}
// SAFETY: as above.
unsafe impl Sync for Unit {}

impl Drop for Unit {
    fn drop(&mut self) {
        // SAFETY: the unit this value owns, disposed once; nothing pulls
        // it any more (every owner is gone).
        unsafe {
            AudioUnitUninitialize(self.0);
            AudioComponentInstanceDispose(self.0);
        }
    }
}

impl Unit {
    /// A global-scope `Float64` property (latency, tail time), seconds.
    pub fn get_f64(&self, id: u32) -> Option<f64> {
        let mut v = 0.0f64;
        let mut size = std::mem::size_of::<f64>() as u32;
        // SAFETY: an f64 out-pointer of the stated size.
        let s = unsafe {
            AudioUnitGetProperty(
                self.0,
                id,
                kAudioUnitScope_Global,
                0,
                (&mut v as *mut f64).cast(),
                &mut size,
            )
        };
        (s == 0).then_some(v)
    }

    /// A global-scope `SInt32` property.
    pub fn get_i32(&self, id: u32) -> Option<i32> {
        let mut v = 0i32;
        let mut size = std::mem::size_of::<i32>() as u32;
        // SAFETY: an i32 out-pointer of the stated size.
        let s = unsafe {
            AudioUnitGetProperty(
                self.0,
                id,
                kAudioUnitScope_Global,
                0,
                (&mut v as *mut i32).cast(),
                &mut size,
            )
        };
        (s == 0 && size as usize == std::mem::size_of::<i32>()).then_some(v)
    }

    /// Whether the unit asks for MIDI 2.0 (`AudioUnitMIDIProtocol`).
    pub fn takes_midi2(&self) -> bool {
        self.get_i32(kAudioUnitProperty_AudioUnitMIDIProtocol) == Some(kMIDIProtocol_2_0)
    }

    /// `kAudioUnitProperty_Latency` in frames at `rate`.
    pub fn latency(&self, rate: f64) -> u32 {
        self.get_f64(kAudioUnitProperty_Latency)
            .map_or(0, |s| (s * rate).round().max(0.0) as u32)
    }

    /// `kAudioUnitProperty_TailTime` in frames at `rate` (an hour or more
    /// is infinite).
    pub fn tail(&self, rate: f64) -> Tail {
        match self.get_f64(kAudioUnitProperty_TailTime) {
            Some(s) if (0.0..3600.0).contains(&s) => Tail::Samples((s * rate).ceil() as u32),
            Some(_) => Tail::Infinite,
            None => Tail::Samples(0),
        }
    }

    /// A global parameter's value.
    pub fn value(&self, id: u32) -> f64 {
        let mut v = 0.0f32;
        // SAFETY: an f32 out-pointer.
        unsafe { AudioUnitGetParameter(self.0, id, kAudioUnitScope_Global, 0, &mut v) };
        f64::from(v)
    }

    /// The unit's `ClassInfo`, as a binary property list.
    pub fn save_state(&self) -> Result<Vec<u8>, StateError> {
        let mut list: CFPropertyListRef = ptr::null();
        let mut size = std::mem::size_of::<CFPropertyListRef>() as u32;
        // SAFETY: the property is a property list we own once returned.
        let status = unsafe {
            AudioUnitGetProperty(
                self.0,
                kAudioUnitProperty_ClassInfo,
                kAudioUnitScope_Global,
                0,
                (&mut list as *mut CFPropertyListRef).cast(),
                &mut size,
            )
        };
        if status != 0 {
            return Err(StateError::Refused {
                call: "ClassInfo",
                result: status,
            });
        }
        // SAFETY: the list the unit returned, released once copied.
        let bytes = unsafe {
            let bytes = plist_bytes(list);
            if !list.is_null() {
                CFRelease(list);
            }
            bytes
        };
        bytes.ok_or(StateError::Refused {
            call: "ClassInfo",
            result: status,
        })
    }

    pub fn load_state(&self, bytes: &[u8]) -> Result<(), StateError> {
        let list = plist_from(bytes);
        if list.is_null() {
            return Err(StateError::Unreadable { bytes: bytes.len() });
        }
        // SAFETY: the property takes a pointer to the property list,
        // which the unit reads during the call; released after.
        let status = unsafe {
            let s = AudioUnitSetProperty(
                self.0,
                kAudioUnitProperty_ClassInfo,
                kAudioUnitScope_Global,
                0,
                (&list as *const CFPropertyListRef).cast(),
                std::mem::size_of::<CFPropertyListRef>() as u32,
            );
            CFRelease(list);
            s
        };
        if status == 0 {
            Ok(())
        } else {
            Err(StateError::Refused {
                call: "ClassInfo",
                result: status,
            })
        }
    }
}
