//! Owned CoreFoundation objects: built for the aggregate-device
//! description, read back from string properties.

use super::ffi::cf::*;
use std::ffi::c_char;
use std::ptr;

/// A CF object this crate holds one reference to (Create rule).
pub(crate) struct CfOwned(CFTypeRef);

impl CfOwned {
    /// Takes ownership of `raw` (returned by a Create/Copy call), or
    /// `None` if it is null.
    ///
    /// # Safety
    /// `raw` must be null or a valid CF object whose +1 reference the
    /// caller transfers.
    pub(crate) unsafe fn from_create(raw: CFTypeRef) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    pub(crate) fn as_ptr(&self) -> CFTypeRef {
        self.0
    }

    pub(crate) fn string(s: &str) -> Self {
        // SAFETY: `s` is valid for `s.len()` bytes; UTF-8 is what Rust
        // strings hold. A null return (allocation failure) aborts below.
        let raw = unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                s.as_ptr(),
                s.len() as CFIndex,
                kCFStringEncodingUTF8,
                0,
            )
        };
        // SAFETY: CFStringCreateWithBytes follows the Create rule.
        unsafe { Self::from_create(raw) }.expect("CFStringCreateWithBytes")
    }

    pub(crate) fn i32(v: i32) -> Self {
        // SAFETY: `v` outlives the call; the type tag matches i32.
        let raw =
            unsafe { CFNumberCreate(ptr::null(), kCFNumberSInt32Type, (&v as *const i32).cast()) };
        // SAFETY: CFNumberCreate follows the Create rule.
        unsafe { Self::from_create(raw) }.expect("CFNumberCreate")
    }

    pub(crate) fn dictionary(entries: &[(&str, CfOwned)]) -> Self {
        let keys: Vec<CfOwned> = entries.iter().map(|(k, _)| Self::string(k)).collect();
        let kp: Vec<CFTypeRef> = keys.iter().map(Self::as_ptr).collect();
        let vp: Vec<CFTypeRef> = entries.iter().map(|(_, v)| v.as_ptr()).collect();
        // SAFETY: both arrays hold `entries.len()` live CF objects; the
        // CFType callbacks retain them, so the dictionary outlives `keys`.
        let raw = unsafe {
            CFDictionaryCreate(
                ptr::null(),
                kp.as_ptr(),
                vp.as_ptr(),
                kp.len() as CFIndex,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        };
        // SAFETY: CFDictionaryCreate follows the Create rule.
        unsafe { Self::from_create(raw) }.expect("CFDictionaryCreate")
    }

    pub(crate) fn array(items: &[CfOwned]) -> Self {
        let p: Vec<CFTypeRef> = items.iter().map(Self::as_ptr).collect();
        // SAFETY: `p` holds `items.len()` live CF objects, retained by the
        // CFType callbacks.
        let raw = unsafe {
            CFArrayCreate(
                ptr::null(),
                p.as_ptr(),
                p.len() as CFIndex,
                &raw const kCFTypeArrayCallBacks,
            )
        };
        // SAFETY: CFArrayCreate follows the Create rule.
        unsafe { Self::from_create(raw) }.expect("CFArrayCreate")
    }

    /// Reads this object as a CFString.
    ///
    /// # Safety
    /// The object must be a CFString.
    pub(crate) unsafe fn to_string_lossy(&self) -> String {
        // SAFETY: caller guarantees a CFString.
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

impl Drop for CfOwned {
    fn drop(&mut self) {
        // SAFETY: we own exactly one reference, released once.
        unsafe { CFRelease(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_round_trip() {
        let s = CfOwned::string("MacBook Air Speakers — ünïcode");
        // SAFETY: built as a CFString above.
        let back = unsafe { s.to_string_lossy() };
        assert_eq!(back, "MacBook Air Speakers — ünïcode");
    }

    #[test]
    fn builds_nested_description() {
        let sub = CfOwned::dictionary(&[("uid", CfOwned::string("x")), ("drift", CfOwned::i32(1))]);
        let _d = CfOwned::dictionary(&[("subdevices", CfOwned::array(&[sub]))]);
    }
}
