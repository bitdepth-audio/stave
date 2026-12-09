//! Asking the OS for the cores an audio thread gets.

/// Make the calling thread what Bloom's callback and workers are, as far
/// as that goes without a device: user-interactive, and on macOS a
/// time-constraint thread for blocks of `frames` at `sample_rate` (the
/// device layer's own call; joining the device's workgroup, the last
/// step in the app, needs a device). A bench thread that sleeps between
/// blocks is otherwise put on an Apple Silicon efficiency core, where a
/// block takes three times as long.
pub fn audio(frames: usize, sample_rate: f64) {
    interactive();
    // Refused where there is no such policy (and by the stub off macOS):
    // the thread then runs as any busy thread does.
    #[cfg(feature = "coreaudio")]
    let _ = bitdepth_coreaudio::set_realtime_policy(frames as u32, sample_rate);
    #[cfg(not(feature = "coreaudio"))]
    let _ = (frames, sample_rate);
}

#[cfg(target_os = "macos")]
fn interactive() {
    // SAFETY: sets the calling thread's own QoS class; no memory involved.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

/// Other systems run a busy thread on any core.
#[cfg(not(target_os = "macos"))]
fn interactive() {}
