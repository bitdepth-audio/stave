//! Ending the process. Bloom ends with `_exit` once its work is safe
//! (`studio::close`), not by returning from `main`: a normal exit runs
//! every loaded library's static destructors, and plugin libraries
//! crash in theirs while their instances are still alive (UAD's SDK
//! segfaulted on every quit).
//!
//! macOS can also quit Bloom from outside (Dock › Quit, logout, restart,
//! `osascript … quit`): AppKit's `terminate:` then calls `exit` directly,
//! past the window's close and `on_exit`. Its will-terminate notification
//! is the last word Bloom gets, so that is where it closes and ends.

use std::sync::OnceLock;

use crate::studio::Shared;

static STUDIO: OnceLock<Shared> = OnceLock::new();

/// End the process now, without destructors.
#[cfg(not(target_arch = "wasm32"))]
pub fn now() -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // SAFETY: `_exit` only ends the process.
    unsafe { libc::_exit(0) }
}

#[cfg(target_arch = "wasm32")]
pub fn now() -> ! {
    std::process::abort()
}

/// Close `st` and end the process when AppKit is about to terminate.
pub fn on_terminate(st: &Shared) {
    if STUDIO.set(st.clone()).is_ok() {
        #[cfg(target_os = "macos")]
        mac::observe();
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{c_char, c_void};

    use super::{now, STUDIO};
    use crate::studio;

    type Callback =
        extern "C" fn(*const c_void, *mut c_void, *const c_void, *const c_void, *const c_void);

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFNotificationCenterGetLocalCenter() -> *const c_void;
        fn CFNotificationCenterAddObserver(
            center: *const c_void,
            observer: *const c_void,
            callback: Callback,
            name: *const c_void,
            object: *const c_void,
            behavior: isize,
        );
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const c_char,
            encoding: u32,
        ) -> *const c_void;
    }

    const UTF8: u32 = 0x0800_0100;
    /// `CFNotificationSuspensionBehaviorDeliverImmediately`.
    const IMMEDIATELY: isize = 4;
    static OBSERVER: u8 = 0;

    extern "C" fn terminating(
        _center: *const c_void,
        _observer: *mut c_void,
        _name: *const c_void,
        _object: *const c_void,
        _info: *const c_void,
    ) {
        if let Some(st) = STUDIO.get() {
            studio::close(st, false);
        }
        now();
    }

    pub fn observe() {
        // SAFETY: plain CoreFoundation calls with valid arguments; the name
        // string is deliberately never released (the observer lives as long
        // as the process), and the local center is the one AppKit posts to.
        unsafe {
            let name = CFStringCreateWithCString(
                std::ptr::null(),
                c"NSApplicationWillTerminateNotification".as_ptr(),
                UTF8,
            );
            CFNotificationCenterAddObserver(
                CFNotificationCenterGetLocalCenter(),
                &OBSERVER as *const u8 as *const c_void,
                terminating,
                name,
                std::ptr::null(),
                IMMEDIATELY,
            );
        }
    }
}
