//! Render cost per 64-frame block for lanes of 10 and 10,000 points,
//! during playback (cursor walking) and after a jump on every block
//! (binary search). Prints ns/block; run with `--release --nocapture`.

use std::hint::black_box;
use std::time::Instant;

use bitdepth_engine::automation::{Lane, Point};
use bitdepth_engine::Transport;

const BLOCKS: u64 = 20_000;

fn measure(points: usize, curve: f32, jump: bool) -> f64 {
    let (mut w, mut r) = Lane::new(points);
    // Points every 1/8 beat: at 120 BPM / 48 kHz a 64-frame block spans
    // 1/375 beat, so playback crosses a segment every ~47 blocks.
    let list: Vec<Point> = (0..points)
        .map(|i| Point::curved(i as f64 / 8.0, (i % 2) as f32, curve))
        .collect();
    w.publish(&list).unwrap();
    let span = points as u64 * 48_000 / 16; // samples covered by the lane
    let t = Transport {
        playing: true,
        position: 0,
        tempo: 120.0,
        loop_region: None,
    };
    let step = t.beats_per_frame(48_000.0);
    let mut buf = [0.0f32; 64];
    let start = Instant::now();
    for b in 0..BLOCKS {
        let pos = if jump {
            (b * 7919 * 64) % span
        } else {
            (b * 64) % span
        };
        assert!(r.render(
            Transport { position: pos, ..t }.beat(48_000.0),
            step,
            black_box(&mut buf)
        ));
    }
    start.elapsed().as_nanos() as f64 / BLOCKS as f64
}

#[test]
fn render_cost_per_64_frame_block() {
    for points in [10, 10_000] {
        for (curve, kind) in [(0.0, "linear"), (0.6, "curved")] {
            let play = measure(points, curve, false);
            let jump = measure(points, curve, true);
            println!("{points:>6} points {kind}: {play:7.1} ns/block playing, {jump:7.1} ns/block jumping");
        }
    }
}
