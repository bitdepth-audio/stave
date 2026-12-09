//! The main thread's event loop when no window runs it (`bitdepth open
//! --headless`, a test, a benchmark). Plugins live on that loop:
//!
//! ```text
//! macOS      the thread's CFRunLoop: asynchronous loaders, timers
//! Windows    the thread's message queue: a plugin's windows and timers
//! elsewhere  nothing: no plugin here is given a loop
//! ```

use std::time::Duration;

use crate::Instant;

/// Serve the calling thread's event loop for `period`, then return.
pub fn service(period: Duration) {
    let start = Instant::now();
    os::service(period);
    // A loop with nothing to wait for may return at once.
    std::thread::sleep(period.saturating_sub(start.elapsed()));
}

#[cfg(target_os = "macos")]
mod os {
    use std::ffi::c_void;
    use std::time::Duration;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: u8) -> i32;
    }

    pub fn service(period: Duration) {
        // SAFETY: the calling thread services its own run loop using CoreFoundation's static mode.
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, period.as_secs_f64(), 0);
        }
    }
}

#[cfg(windows)]
mod os {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::System::Threading::INFINITE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG,
        PM_REMOVE, QS_ALLINPUT,
    };

    /// The wait that covers `left`, in the milliseconds Windows takes:
    /// rounded up (a wait cut short would spin), and never the value
    /// that means "for ever".
    fn wait_millis(left: Duration) -> u32 {
        u32::try_from(left.as_micros().div_ceil(1000))
            .map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
    }

    pub fn service(period: Duration) {
        let start = Instant::now();
        loop {
            // SAFETY: a zeroed MSG is a valid out-param; the messages are
            // this thread's own, dispatched to the windows it made.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while start.elapsed() < period
                    && PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0
                {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let left = period.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            // SAFETY: no handles: sleeps until a message arrives or the
            // period is over.
            unsafe {
                MsgWaitForMultipleObjects(0, std::ptr::null(), 0, wait_millis(left), QS_ALLINPUT)
            };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_wait_covers_what_is_left_and_is_never_for_ever() {
            assert_eq!(wait_millis(Duration::from_millis(100)), 100);
            assert_eq!(wait_millis(Duration::from_micros(1)), 1, "rounded up");
            assert_eq!(wait_millis(Duration::from_micros(1001)), 2);
            // 2^32 ms and a little: a plain cast to u32 would wait 5 ms.
            let long = Duration::from_millis((1 << 32) + 5);
            assert_eq!(wait_millis(long), INFINITE - 1);
            assert_eq!(
                wait_millis(Duration::from_millis(u64::from(INFINITE))),
                INFINITE - 1
            );
            assert_eq!(wait_millis(Duration::MAX), INFINITE - 1);
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub fn service(_period: std::time::Duration) {}
}
