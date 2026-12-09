//! Windows: devices can still be listed after the thread that listed
//! them first has ended, because COM is kept up for the process
//! (`host/com.rs` says why).
//!
//! A test binary of its own: beside other tests, any thread that is
//! listing devices or running a watcher keeps COM up meanwhile and the
//! bug cannot show. Without the keeper the failure is an access
//! violation in the second thread's listing, which ends the process.

#![cfg(windows)]

#[test]
fn devices_are_listed_after_the_thread_that_listed_first_has_ended() {
    for _ in 0..4 {
        std::thread::spawn(|| {
            let _ = bitdepth_coreaudio::devices();
        })
        .join()
        .unwrap();
    }
}
