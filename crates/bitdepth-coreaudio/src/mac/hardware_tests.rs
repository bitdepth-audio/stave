//! Device changes on real hardware: loss, simulated by destroying an
//! aggregate device out from under a running stream, and a rate change
//! made behind the stream's back:
//! `cargo test -p bitdepth-coreaudio -- --ignored`. Loss needs distinct
//! default input and output devices (a MacBook's mic and speakers). The
//! streams play silence.

use super::aggregate::Aggregate;
use super::devices::{default_device, device_info, nominal_rate};
use super::ffi::hal::kAudioDevicePropertyNominalSampleRate;
use super::property::{global, set};
use crate::{DeviceEvent, Driver, DriverEngine, DriverStatus, IoContext, Stream, StreamConfig};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A throwaway aggregate of the default output and input devices.
fn aggregate() -> Aggregate {
    let out = device_info(default_device(false).unwrap()).unwrap();
    let inp = device_info(default_device(true).unwrap()).unwrap();
    assert_ne!(out.id, inp.id, "needs distinct default input and output");
    Aggregate::create(&out, &inp).unwrap()
}

fn output_only(device: crate::DeviceId) -> StreamConfig {
    StreamConfig {
        input: None,
        output: device,
        sample_rate: None,
        buffer_frames: 256,
    }
}

fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
#[ignore = "needs audio hardware"]
fn stream_reports_its_device_dying_and_stops_calling() {
    let agg = aggregate();
    let id = agg.id;
    let calls = Arc::new(AtomicU64::new(0));
    let c = calls.clone();
    let stream = Stream::open(output_only(id), move |_| {
        c.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    assert!(wait_for(|| calls.load(Ordering::Relaxed) > 10));
    assert!(stream.is_alive());

    drop(agg);
    assert!(wait_for(|| !stream.is_alive()), "loss not noticed");
    let events: Vec<_> = std::iter::from_fn(|| stream.poll_event()).collect();
    assert!(events.contains(&DeviceEvent::DeviceLost(id)), "{events:?}");
    let after = calls.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        calls.load(Ordering::Relaxed),
        after,
        "callback ran after the loss"
    );
    drop(stream);
}

/// Counts renders and attaches.
struct Fake {
    renders: Arc<AtomicU64>,
    attaches: Arc<AtomicU64>,
}

impl DriverEngine for Fake {
    fn attach(&mut self, _: &Stream) {
        self.attaches.fetch_add(1, Ordering::Relaxed);
    }
    fn render(&mut self, _: &mut IoContext) {
        self.renders.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
#[ignore = "needs audio hardware"]
fn driver_falls_back_to_the_default_output_when_its_device_dies() {
    let (renders, attaches) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let fake = Fake {
        renders: renders.clone(),
        attaches: attaches.clone(),
    };
    let mut driver = Driver::new(fake).unwrap();
    let agg = aggregate();
    let id = agg.id;
    driver.open(output_only(id)).unwrap();
    assert!(wait_for(|| renders.load(Ordering::Relaxed) > 10));

    drop(agg);
    let mut events = Vec::new();
    let fallback = default_device(false).unwrap();
    let recovered = wait_for(|| {
        events.extend(driver.poll_events());
        matches!(driver.status(), DriverStatus::Running(c) if c.output == fallback)
    });
    assert!(recovered, "status {:?}, events {events:?}", driver.status());
    assert!(events.contains(&DeviceEvent::DeviceLost(id)), "{events:?}");
    assert_eq!(attaches.load(Ordering::Relaxed), 2);
    let before = renders.load(Ordering::Relaxed);
    assert!(
        wait_for(|| renders.load(Ordering::Relaxed) > before + 10),
        "engine silent after recovery"
    );
    let engine = driver.into_engine();
    assert!(engine.renders.load(Ordering::Relaxed) > 0);
}

#[test]
#[ignore = "needs audio hardware"]
fn driver_follows_a_rate_change_made_by_someone_else() {
    let out = default_device(false).unwrap();
    let info = device_info(out).unwrap();
    let original = info.nominal_sample_rate;
    let other = if (original - 48_000.0).abs() < 0.5 {
        44_100.0
    } else {
        48_000.0
    };
    assert!(crate::device_info::rate_supported(
        &info.sample_rates,
        other
    ));
    let set_rate = |r: f64| {
        set(
            out.0,
            global(kAudioDevicePropertyNominalSampleRate),
            &r,
            "set rate",
        )
        .unwrap()
    };

    let attaches = Arc::new(AtomicU64::new(0));
    let fake = Fake {
        renders: Arc::default(),
        attaches: attaches.clone(),
    };
    let mut driver = Driver::new(fake).unwrap();
    driver.open(output_only(out)).unwrap();
    assert_eq!(driver.stream().unwrap().sample_rate(), original);

    // Another app (or Audio MIDI Setup) moves the device.
    set_rate(other);
    let mut events = Vec::new();
    let followed = wait_for(|| {
        events.extend(driver.poll_events());
        matches!(driver.status(), DriverStatus::Running(c) if c.sample_rate == Some(other))
    });
    assert!(followed, "status {:?}, events {events:?}", driver.status());
    assert!(
        events.contains(&DeviceEvent::RateChanged {
            device: out,
            rate: other
        }),
        "{events:?}"
    );
    assert_eq!(attaches.load(Ordering::Relaxed), 2);

    // The driver did not change the rate itself, so closing leaves the
    // other app's choice alone.
    driver.close();
    assert!((nominal_rate(out).unwrap() - other).abs() < 0.5);
    set_rate(original);
    assert!(wait_for(
        || nominal_rate(out).is_ok_and(|r| (r - original).abs() < 0.5)
    ));
}
