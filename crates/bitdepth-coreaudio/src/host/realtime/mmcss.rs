//! Windows: the calling thread joins the Multimedia Class Scheduler
//! Service's "Pro Audio" task, which lifts it into the realtime priority
//! band (above every normal thread of every process) for as long as it
//! stays a member. cpal 0.15 means to raise its stream threads but hands
//! `SetThreadPriority` a thread id where it takes a handle, so they run
//! at normal priority until they join here.

use crate::error::{Error, Result};
use windows_sys::w;
use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
use windows_sys::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};

/// Membership of the "Pro Audio" task, at the priority the task gives
/// (`AVRT_PRIORITY_NORMAL`). Leaves the task when dropped, which must be
/// on the thread that joined.
pub(super) struct Priority(HANDLE);

impl Priority {
    pub(super) fn raise() -> Result<Self> {
        let mut task_index = 0;
        // SAFETY: the task name is a NUL-terminated wide string and
        // `task_index` (0: a new task group) is a live u32 to write to.
        let task = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) };
        if task.is_null() {
            // SAFETY: reads the calling thread's last-error value.
            let code = unsafe { GetLastError() };
            return Err(Error::ThreadPriority {
                call: "AvSetMmThreadCharacteristicsW",
                code: code as i32,
            });
        }
        Ok(Self(task))
    }
}

impl Drop for Priority {
    fn drop(&mut self) {
        // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on
        // this thread (the value never leaves its thread-local slot) and
        // is reverted once.
        unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};

    fn priority() -> i32 {
        // SAFETY: the pseudo-handle of the calling thread is always valid.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    /// Where MMCSS cannot be reached (no service) the error says so and
    /// the priority must not have moved.
    #[test]
    fn membership_raises_the_thread_and_leaving_lowers_it() {
        std::thread::spawn(|| {
            let before = priority();
            match Priority::raise() {
                Ok(member) => {
                    let during = priority();
                    drop(member);
                    println!("thread priority {before} -> {during} -> {}", priority());
                    assert!(during > before, "{before} -> {during}");
                    assert_eq!(priority(), before);
                }
                Err(e) => {
                    println!("refused: {e}");
                    assert_eq!(priority(), before);
                }
            }
        })
        .join()
        .unwrap();
    }
}
