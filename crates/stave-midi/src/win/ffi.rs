//! The WinMM functions and types this backend uses (mmeapi.h),
//! declared by hand: the framework's graph has no Windows binding
//! crate, and this is all of it.

use core::ffi::c_void;

/// `HMIDIIN`.
pub(super) type Handle = *mut c_void;

/// `MMSYSERR_NOERROR`.
pub(super) const NO_ERROR: u32 = 0;
/// `CALLBACK_FUNCTION`: `midiInOpen`'s callback is a function.
pub(super) const CALLBACK_FUNCTION: u32 = 0x0003_0000;
/// `MM_MIM_DATA`: the callback message that carries a short message.
pub(super) const MIM_DATA: u32 = 0x3C3;

/// `MIDIINCAPSW`. The header packs it to one byte, which changes
/// nothing: every field already sits at a multiple of its size.
#[repr(C)]
pub(super) struct MidiInCapsW {
    pub(super) manufacturer: u16,
    pub(super) product: u16,
    pub(super) driver_version: u32,
    /// `szPname`: NUL-terminated UTF-16.
    pub(super) name: [u16; 32],
    pub(super) support: u32,
}

#[link(name = "winmm")]
extern "system" {
    pub(super) fn midiInGetNumDevs() -> u32;
    pub(super) fn midiInGetDevCapsW(device: usize, caps: *mut MidiInCapsW, size: u32) -> u32;
    pub(super) fn midiInOpen(
        handle: *mut Handle,
        device: u32,
        callback: usize,
        instance: usize,
        flags: u32,
    ) -> u32;
    pub(super) fn midiInGetID(handle: Handle, device: *mut u32) -> u32;
    pub(super) fn midiInStart(handle: Handle) -> u32;
    pub(super) fn midiInReset(handle: Handle) -> u32;
    pub(super) fn midiInClose(handle: Handle) -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caps_struct_has_the_headers_layout() {
        // sizeof(MIDIINCAPSW) and offsetof(szPname), offsetof(dwSupport).
        assert_eq!(std::mem::size_of::<MidiInCapsW>(), 76);
        assert_eq!(std::mem::offset_of!(MidiInCapsW, name), 8);
        assert_eq!(std::mem::offset_of!(MidiInCapsW, support), 72);
    }

    #[test]
    fn winmm_answers_through_these_declarations() {
        // SAFETY: no preconditions.
        let count = unsafe { midiInGetNumDevs() };
        let mut caps = MidiInCapsW {
            manufacturer: 0,
            product: 0,
            driver_version: 0,
            name: [0; 32],
            support: 0,
        };
        let size = std::mem::size_of::<MidiInCapsW>() as u32;
        // One past the last device: MMSYSERR_BADDEVICEID (2), which
        // WinMM only returns once it has accepted the size it was given.
        // SAFETY: `caps` is a valid out-pointer of the size passed.
        let status = unsafe { midiInGetDevCapsW(count as usize, &mut caps, size) };
        assert_eq!(status, 2);
        let mut index = 0;
        // MMSYSERR_INVALHANDLE (5) for a handle that is none.
        // SAFETY: `index` is a valid out-pointer; a null handle is refused.
        assert_eq!(unsafe { midiInGetID(std::ptr::null_mut(), &mut index) }, 5);
    }
}
