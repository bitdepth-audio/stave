//! Ending a backend's own thread (the WinMM device poll, the ALSA
//! sequencer read).

use std::thread::JoinHandle;

/// Waits for `thread` to end. A panic on it continues on the calling
/// thread instead of being lost with the join's result (unless that
/// thread is already unwinding, when a second panic would abort).
pub(crate) fn join(thread: JoinHandle<()>) {
    if let Err(panic) = thread.join() {
        if !std::thread::panicking() {
            std::panic::resume_unwind(panic);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_that_ended_joins_quietly() {
        join(std::thread::spawn(|| {}));
    }

    #[test]
    fn a_panic_on_the_thread_continues_in_the_joiner() {
        let thread = std::thread::spawn(|| panic!("the read failed"));
        let joining = std::panic::AssertUnwindSafe(|| join(thread));
        let panic = std::panic::catch_unwind(joining).expect_err("the panic was lost");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"the read failed"));
    }
}
