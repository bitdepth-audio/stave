//! COM stays up for the life of the process on Windows.
//!
//! cpal keeps one device enumerator for the process, made by whichever
//! thread asks first, and has every thread it runs on enter and leave COM
//! on its own. When the last such thread ends, COM unloads the audio
//! library the enumerator lives in, and the next thread to list devices
//! calls into freed memory (an access violation in
//! `IMMDeviceEnumerator::EnumAudioEndpoints`: a second device watcher
//! after the first one's thread had ended). One parked thread that never
//! leaves COM keeps the library loaded.

use std::sync::{mpsc, Once};

use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Before the first call into cpal: COM is up and stays up.
pub(crate) fn keep() {
    static KEPT: Once = Once::new();
    KEPT.call_once(|| {
        let (entered, wait) = mpsc::channel();
        let keeper = std::thread::Builder::new()
            .name("bitdepth-com".into())
            .spawn(move || {
                // SAFETY: a plain call on this thread, never balanced by
                // CoUninitialize: the thread parks until the process ends.
                let result =
                    unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
                let _ = entered.send(result);
                loop {
                    std::thread::park();
                }
            });
        // Without the thread (or with COM refusing it) cpal is as it was.
        if keeper.is_ok() {
            let _ = wait.recv();
        }
    });
}

#[cfg(test)]
mod tests {
    /// On a machine with no audio service (CI's Windows runner) the second
    /// thread's listing was an access violation.
    #[test]
    fn devices_are_listed_after_the_thread_that_listed_first_has_ended() {
        for _ in 0..4 {
            std::thread::spawn(|| {
                let _ = crate::devices();
            })
            .join()
            .unwrap();
        }
    }
}
