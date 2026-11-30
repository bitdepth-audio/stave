//! An owned CFString: built from `&str` for names, read back from
//! CoreMIDI string properties.

use std::ffi::c_char;
use std::ptr;

use super::ffi::cf::*;

/// A CFString this crate holds one reference to (Create rule).
pub(super) struct CfString(CFStringRef);

impl CfString {
    pub(super) fn new(s: &str) -> Self {
        // SAFETY: `s` is valid for `s.len()` bytes of UTF-8.
        let raw = unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                s.as_ptr(),
                s.len() as CFIndex,
                kCFStringEncodingUTF8,
                0,
            )
        };
        assert!(!raw.is_null(), "CFStringCreateWithBytes");
        Self(raw)
    }

    /// Takes ownership of `raw`, or `None` if it is null.
    ///
    /// # Safety
    /// `raw` must be null or a CFString whose +1 reference the caller
    /// transfers (a Create/Copy result).
    pub(super) unsafe fn from_create(raw: CFStringRef) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    pub(super) fn as_ptr(&self) -> CFStringRef {
        self.0
    }

    pub(super) fn to_string_lossy(&self) -> String {
        // SAFETY: `self.0` is a live CFString.
        let len = unsafe { CFStringGetLength(self.0) };
        // SAFETY: pure size computation.
        let cap = unsafe { CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) } + 1;
        let mut buf = vec![0u8; cap.max(1) as usize];
        // SAFETY: `buf` is `cap` writable bytes; the call NUL-terminates.
        let ok = unsafe {
            CFStringGetCString(
                self.0,
                buf.as_mut_ptr() as *mut c_char,
                cap,
                kCFStringEncodingUTF8,
            )
        };
        if ok == 0 {
            return String::new();
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    }
}

impl Drop for CfString {
    fn drop(&mut self) {
        // SAFETY: we own exactly one reference, released once.
        unsafe { CFRelease(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        assert_eq!(
            CfString::new("KeyStep — ünï").to_string_lossy(),
            "KeyStep — ünï"
        );
    }
}
