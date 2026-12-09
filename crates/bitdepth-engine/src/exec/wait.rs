//! How an idle worker waits for the next piece of work: it parks.
//!
//! Work appears when a block starts or a finishing cluster readies more
//! successors than it keeps for itself. Waking a parked worker costs a
//! syscall on the thread that published the work (possibly the device
//! callback), the one deliberate syscall on the audio path.

use std::sync::atomic::Ordering;

use super::PoolShared;

/// Block worker `me` until the work sequence moves past `seen` or the
/// pool shuts down.
pub(crate) fn wait_for_work(sh: &PoolShared, me: usize, seen: u32) {
    let changed =
        || sh.work_seq.load(Ordering::SeqCst) != seen || sh.shutdown.load(Ordering::Relaxed);
    park(sh, me, seen, &changed);
}

/// Announce sleep, re-check, then park until woken with new work.
/// On macOS uses Darwin's 32-bit `__ulock_wait` so `signal` wakes all
/// sleeping workers in a single lock-free broadcast syscall.
#[cfg(target_os = "macos")]
fn park(sh: &PoolShared, _me: usize, seen: u32, changed: &dyn Fn() -> bool) {
    // Brief spin (~32 iterations) catches back-to-back successor hand-offs
    // within the same block without a kernel trip.
    for _ in 0..32 {
        if changed() {
            return;
        }
        std::hint::spin_loop();
    }
    sh.sleepers.fetch_add(1, Ordering::SeqCst);
    while !changed() {
        sh.ulock_wait(seen);
    }
    sh.sleepers.fetch_sub(1, Ordering::Relaxed);
}

#[cfg(not(target_os = "macos"))]
fn park(sh: &PoolShared, me: usize, _seen: u32, changed: &dyn Fn() -> bool) {
    sh.sleeping[me].store(true, Ordering::SeqCst);
    while !changed() {
        std::thread::park();
    }
    sh.sleeping[me].store(false, Ordering::SeqCst);
}
