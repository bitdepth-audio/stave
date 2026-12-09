//! Enumerating WinMM input devices.

use windows_sys::Win32::Media::Audio::{midiInGetDevCapsW, midiInGetNumDevs, MIDIINCAPSW};
use windows_sys::Win32::Media::MMSYSERR_NOERROR;

use crate::named::named;
use crate::source::Source;

/// Every MIDI input device, in WinMM's order.
pub fn sources() -> Vec<Source> {
    devices().into_iter().map(|(_, source)| source).collect()
}

/// Every input device with its index: what `midiInOpen` takes, valid
/// only until the device list next changes.
pub(super) fn devices() -> Vec<(u32, Source)> {
    // SAFETY: no preconditions.
    let count = unsafe { midiInGetNumDevs() };
    named((0..count).filter_map(|i| Some((i, name(i)?))).collect())
}

/// The device's product name, or `None` if it left since the count.
fn name(index: u32) -> Option<String> {
    let mut caps = MIDIINCAPSW::default();
    let size = std::mem::size_of::<MIDIINCAPSW>() as u32;
    // SAFETY: `caps` is a valid out-pointer of the size passed.
    let status = unsafe { midiInGetDevCapsW(index as usize, &mut caps, size) };
    // Copied out: the struct is packed, so the field cannot be borrowed.
    let wide = caps.szPname;
    (status == MMSYSERR_NOERROR).then(|| from_wide(&wide))
}

/// A NUL-terminated UTF-16 buffer as a string.
fn from_wide(wide: &[u16]) -> String {
    let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_ends_at_the_first_nul() {
        let mut wide = [0u16; 32];
        for (w, c) in wide.iter_mut().zip("Arturia KeyStep 37".encode_utf16()) {
            *w = c;
        }
        wide[20] = b'x' as u16; // stale bytes after the terminator
        assert_eq!(from_wide(&wide), "Arturia KeyStep 37");
    }

    #[test]
    fn a_full_buffer_has_no_terminator() {
        let wide: Vec<u16> = "é".repeat(32).encode_utf16().collect();
        assert_eq!(from_wide(&wide), "é".repeat(32));
    }

    #[test]
    #[ignore = "needs a connected MIDI input device: with none the listing is empty and nothing is checked"]
    fn listing_agrees_with_the_device_count() {
        // SAFETY: no preconditions.
        let count = unsafe { midiInGetNumDevs() } as usize;
        let listed = devices();
        assert!(!listed.is_empty(), "no MIDI input device is connected");
        assert!(listed.len() <= count);
        assert!(listed.iter().all(|(i, _)| (*i as usize) < count));
        assert!(listed.iter().all(|(_, source)| !source.name.is_empty()));
        assert_eq!(sources().len(), listed.len());
    }
}
