//! Typed access to HAL object properties. All raw property I/O goes
//! through here, so size checks live in one place.

use super::cf::CfOwned;
use super::ffi::hal::*;
use crate::error::{Error, Result};
use std::ffi::c_void;
use std::mem::{size_of, MaybeUninit};
use std::ptr;

/// Types any bit pattern of the right size is a valid value of.
///
/// # Safety
/// Implementors must be plain old data: no invalid bit patterns, no
/// drop glue.
pub(crate) unsafe trait Pod: Copy {}
// SAFETY: integers, floats and raw pointers accept every bit pattern.
unsafe impl Pod for u32 {}
// SAFETY: as above.
unsafe impl Pod for f64 {}
// SAFETY: as above.
unsafe impl Pod for *mut c_void {}
// SAFETY: as above.
unsafe impl Pod for *const c_void {}
// SAFETY: a struct of two f64s.
unsafe impl Pod for AudioValueRange {}
// SAFETY: a struct of f64 and u32s.
unsafe impl Pod for AudioStreamBasicDescription {}

pub(crate) fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

pub(crate) fn global(selector: u32) -> AudioObjectPropertyAddress {
    address(selector, kAudioObjectPropertyScopeGlobal)
}

pub(crate) fn check(status: OSStatus, call: &'static str) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(Error::Os { call, status })
    }
}

pub(crate) fn get<T: Pod>(
    obj: AudioObjectID,
    addr: AudioObjectPropertyAddress,
    call: &'static str,
) -> Result<T> {
    let mut out = MaybeUninit::<T>::uninit();
    let mut size = size_of::<T>() as u32;
    // SAFETY: `out` is `size` writable bytes; the HAL writes at most that.
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj,
            &addr,
            0,
            ptr::null(),
            &mut size,
            out.as_mut_ptr().cast(),
        )
    };
    check(status, call)?;
    if size as usize != size_of::<T>() {
        return Err(Error::BadPropertySize {
            call,
            expected: size_of::<T>(),
            got: size as usize,
        });
    }
    // SAFETY: the HAL filled all `size_of::<T>()` bytes and T is Pod.
    Ok(unsafe { out.assume_init() })
}

fn data_size(
    obj: AudioObjectID,
    addr: AudioObjectPropertyAddress,
    call: &'static str,
) -> Result<u32> {
    let mut size = 0u32;
    // SAFETY: `addr` and `size` are valid for the call.
    let status = unsafe { AudioObjectGetPropertyDataSize(obj, &addr, 0, ptr::null(), &mut size) };
    check(status, call)?;
    Ok(size)
}

pub(crate) fn get_vec<T: Pod + Default>(
    obj: AudioObjectID,
    addr: AudioObjectPropertyAddress,
    call: &'static str,
) -> Result<Vec<T>> {
    let size = data_size(obj, addr, call)?;
    let mut v = vec![T::default(); size as usize / size_of::<T>()];
    let mut size = (v.len() * size_of::<T>()) as u32;
    // SAFETY: `v` is `size` writable bytes of Pod elements.
    let status = unsafe {
        AudioObjectGetPropertyData(obj, &addr, 0, ptr::null(), &mut size, v.as_mut_ptr().cast())
    };
    check(status, call)?;
    v.truncate(size as usize / size_of::<T>());
    Ok(v)
}

/// A variable-length property as raw bytes (e.g. an `AudioBufferList`).
pub(crate) fn get_bytes(
    obj: AudioObjectID,
    addr: AudioObjectPropertyAddress,
    call: &'static str,
) -> Result<Vec<u8>> {
    let mut size = data_size(obj, addr, call)?;
    // u64 backing keeps the buffer 8-aligned, as the HAL's structs expect.
    let mut words = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: `words` is at least `size` writable bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            obj,
            &addr,
            0,
            ptr::null(),
            &mut size,
            words.as_mut_ptr().cast(),
        )
    };
    check(status, call)?;
    Ok(words
        .iter()
        .flat_map(|w| w.to_ne_bytes())
        .take(size as usize)
        .collect())
}

pub(crate) fn get_string(
    obj: AudioObjectID,
    addr: AudioObjectPropertyAddress,
    call: &'static str,
) -> Result<String> {
    let raw: *const c_void = get(obj, addr, call)?;
    // SAFETY: string properties return a +1 CFStringRef the caller releases.
    match unsafe { CfOwned::from_create(raw) } {
        // SAFETY: the property's documented type is CFString.
        Some(s) => Ok(unsafe { s.to_string_lossy() }),
        None => Ok(String::new()),
    }
}

pub(crate) fn set<T: Pod>(
    obj: AudioObjectID,
    addr: AudioObjectPropertyAddress,
    value: &T,
    call: &'static str,
) -> Result<()> {
    // SAFETY: `value` is `size_of::<T>()` readable bytes.
    let status = unsafe {
        AudioObjectSetPropertyData(
            obj,
            &addr,
            0,
            ptr::null(),
            size_of::<T>() as u32,
            (value as *const T).cast(),
        )
    };
    check(status, call)
}
