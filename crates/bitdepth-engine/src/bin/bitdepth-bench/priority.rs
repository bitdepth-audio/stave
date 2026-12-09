//! Asking the OS for the cores an audio thread gets.

/// Mark the calling thread as one the user is waiting on. In the app the
/// device layer makes the callback and the workers time-constraint
/// threads in the device's workgroup, which run on the performance
/// cores; a bench thread that sleeps between blocks is otherwise put on
/// an Apple Silicon efficiency core, where a block takes three times as
/// long.
#[cfg(target_os = "macos")]
pub fn interactive() {
    // SAFETY: sets the calling thread's own QoS class; no memory involved.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

/// Other systems run a busy thread on any core.
#[cfg(not(target_os = "macos"))]
pub fn interactive() {}
