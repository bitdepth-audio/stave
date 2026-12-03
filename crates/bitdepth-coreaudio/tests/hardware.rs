//! Needs a real output device: `cargo test -p bitdepth-coreaudio -- --ignored`.
//! Plays silence at the device's current rate, so it is inaudible and
//! leaves the system rate alone.

#![cfg(target_os = "macos")]

use bitdepth_coreaudio::{current_worker_status, default_device, devices, Stream, StreamConfig};
use std::time::Duration;

#[test]
#[ignore = "needs audio hardware"]
fn opens_default_output_and_joins_workgroup() {
    assert!(!devices().unwrap().is_empty());
    let config = StreamConfig {
        input: None,
        output: default_device(false).unwrap(),
        sample_rate: None,
        buffer_frames: 128,
    };
    let stream = Stream::open(config, |io| {
        for ch in 0..io.output_channels() {
            io.output(ch).fill(0.0);
        }
    })
    .unwrap();
    assert_eq!(stream.latency().output.buffer, 128);
    assert!(stream.max_parallel_threads().unwrap() >= 1);

    let hook = stream.worker_setup();
    let status = std::thread::spawn(move || {
        hook(0);
        current_worker_status()
    })
    .join()
    .unwrap()
    .expect("hook ran");
    assert_eq!(status.join, Ok(()));
    assert_eq!(status.policy, Ok(()));

    std::thread::sleep(Duration::from_millis(300));
    assert!(stream.cycles() > 10, "cycles {}", stream.cycles());
    assert!(!stream.panicked());
}
