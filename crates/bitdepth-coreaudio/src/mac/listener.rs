//! HAL property listeners as owned values: registered on construction,
//! removed on drop, calling a Rust closure on the HAL's notification
//! thread.

use super::ffi::hal::*;
use super::property::{check, global, set};
use crate::error::Result;
use std::ffi::c_void;
use std::sync::Once;

/// What a listener calls: the object and the addresses that changed.
type Notify = dyn Fn(AudioObjectID, &[AudioObjectPropertyAddress]) + Send + Sync;

/// One registered (object, address) listener.
pub(crate) struct PropertyListener {
    object: AudioObjectID,
    addr: AudioObjectPropertyAddress,
    /// `Box<Box<Notify>>` leaked for the HAL; reclaimed in drop.
    client: *mut Box<Notify>,
}

// SAFETY: `client` points at a `Send + Sync` closure that only the HAL's
// notification thread calls; this value only registers and removes it.
unsafe impl Send for PropertyListener {}
// SAFETY: `&self` exposes nothing.
unsafe impl Sync for PropertyListener {}

/// HAL notifications need a thread. With no run loop set, the HAL waits
/// for the main run loop, which a CLI or engine thread never spins; NULL
/// tells it to use its own thread.
pub(crate) fn hal_notifications_on_own_thread() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let none: *const c_void = std::ptr::null();
        let _ = set(
            kAudioObjectSystemObject,
            global(kAudioHardwarePropertyRunLoop),
            &none,
            "rnlp",
        );
    });
}

/// # Safety
/// `client` is a `*mut Box<Notify>` registered by [`PropertyListener::add`]
/// and kept alive until the listener is removed.
unsafe extern "C" fn trampoline(
    object: AudioObjectID,
    count: u32,
    addresses: *const AudioObjectPropertyAddress,
    client: *mut c_void,
) -> OSStatus {
    // SAFETY: per contract.
    let notify = unsafe { &*client.cast::<Box<Notify>>() };
    let addrs = if addresses.is_null() {
        &[][..]
    } else {
        // SAFETY: the HAL passes `count` valid addresses.
        unsafe { std::slice::from_raw_parts(addresses, count as usize) }
    };
    notify(object, addrs);
    0
}

impl PropertyListener {
    /// Call `notify` whenever `selector` (global scope) changes on `object`.
    pub(crate) fn add(
        object: AudioObjectID,
        selector: u32,
        notify: impl Fn(AudioObjectID, &[AudioObjectPropertyAddress]) + Send + Sync + 'static,
        call: &'static str,
    ) -> Result<Self> {
        hal_notifications_on_own_thread();
        let addr = global(selector);
        let boxed: Box<Notify> = Box::new(notify);
        let client = Box::into_raw(Box::new(boxed));
        // SAFETY: `client` stays alive until removed in drop (or leaked).
        let status =
            unsafe { AudioObjectAddPropertyListener(object, &addr, trampoline, client.cast()) };
        if let Err(e) = check(status, call) {
            // SAFETY: never registered, so the HAL holds no copy.
            drop(unsafe { Box::from_raw(client) });
            return Err(e);
        }
        Ok(Self {
            object,
            addr,
            client,
        })
    }
}

impl Drop for PropertyListener {
    fn drop(&mut self) {
        // SAFETY: removes the exact (listener, client) pair registered.
        let status = unsafe {
            AudioObjectRemovePropertyListener(
                self.object,
                &self.addr,
                trampoline,
                self.client.cast(),
            )
        };
        if status == 0 {
            // SAFETY: removed, so the HAL no longer calls it.
            drop(unsafe { Box::from_raw(self.client) });
        }
        // Otherwise (the object is already gone) the HAL's state is
        // unknown: leak the closure rather than risk a call into freed
        // memory.
    }
}
