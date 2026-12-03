//! Publishing while the audio thread reads: no torn lists, and the reader
//! never waits (1M reads while the writer publishes as fast as it can).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bitdepth_engine::automation::{Lane, Point};

const CAPACITY: usize = 64;
const READS: usize = 1_000_000;

/// List `k`: `1 + k % CAPACITY` points one beat apart, every value the
/// signature `sig(k)`. Any torn mix of two lists (points or length from
/// different lists) evaluates somewhere to a value that is not one
/// list's signature everywhere.
fn list(k: u32) -> Vec<Point> {
    (0..1 + k as usize % CAPACITY)
        .map(|i| Point::curved(i as f64, sig(k), (i % 3) as f32 - 1.0))
        .collect()
}

fn sig(k: u32) -> f32 {
    (k % 1000) as f32 / 999.0
}

#[test]
fn publish_during_reads_never_tears_or_blocks() {
    let (mut w, mut r) = Lane::new(CAPACITY);
    w.publish(&list(0)).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let stop = done.clone();
    let writer = thread::spawn(move || {
        let mut k = 1u32;
        while !stop.load(Ordering::Relaxed) {
            w.publish(&list(k)).unwrap();
            k += 1;
        }
        k
    });

    let mut buf = [0.0f32; 64];
    let (mut changes, mut last, mut slowest) = (0u64, f32::NAN, Duration::ZERO);
    let start = Instant::now();
    for i in 0..READS {
        let t0 = Instant::now();
        // Sweep every segment of the longest list in one block.
        assert!(r.render(-0.5, CAPACITY as f64 / 64.0, &mut buf));
        let tail = r.value_at(1e6).unwrap();
        slowest = slowest.max(t0.elapsed());
        let v = buf[0];
        assert!(
            buf.iter().all(|x| *x == v),
            "torn list at read {i}: {buf:?}"
        );
        assert!((0..1000).any(|k| sig(k) == v), "not a signature: {v}");
        // A list may have been published between the two calls.
        assert!((0..1000).any(|k| sig(k) == tail), "not a signature: {tail}");
        if v != last {
            changes += 1;
            last = v;
        }
    }
    let elapsed = start.elapsed();
    done.store(true, Ordering::Relaxed);
    let published = writer.join().unwrap();
    println!(
        "{READS} reads in {elapsed:?} ({:.0} ns/read), slowest {slowest:?}; {published} lists published, reader saw {changes} changes",
        elapsed.as_nanos() as f64 / READS as f64
    );
    assert!(changes > 1, "the reader saw new lists");
}
