//! `render` against pointwise `value_at`: across block boundaries, after a
//! jump backward, after a publish; and inactive lanes.

use bitdepth_engine::automation::{Lane, LaneReader, LaneWriter, Point};
use bitdepth_engine::Transport;

const RATE: f64 = 48_000.0;

/// A lane of `n` points one beat apart with varied values and curves.
fn lane(n: usize) -> (LaneWriter, LaneReader) {
    let (mut w, r) = Lane::new(n);
    let points: Vec<Point> = (0..n)
        .map(|i| {
            Point::curved(
                i as f64 * 0.5,
                ((i * 37) % 11) as f32 / 10.0,
                ((i * 13) % 9) as f32 / 4.0 - 1.0,
            )
        })
        .collect();
    w.publish(&points).unwrap();
    (w, r)
}

/// Render `blocks` blocks of `frames` from sample `pos` and compare every
/// sample with `value_at` at that sample's beat (from a fresh reader so
/// its cursor is independent).
fn check(r: &mut LaneReader, pointwise: &mut LaneReader, pos: u64, blocks: usize, frames: usize) {
    let tr = Transport {
        playing: true,
        position: pos,
        tempo: 133.0,
        loop_region: None,
    };
    let step = tr.beats_per_frame(RATE);
    let mut buf = vec![0.0f32; frames];
    for b in 0..blocks {
        let start = pos + (b * frames) as u64;
        let t = Transport {
            position: start,
            ..tr
        };
        assert!(r.render(t.beat(RATE), step, &mut buf));
        for (f, v) in buf.iter().enumerate() {
            let beat = Transport {
                position: start + f as u64,
                ..tr
            }
            .beat(RATE);
            let want = pointwise.value_at(beat).unwrap();
            assert!(
                (v - want).abs() < 1e-5,
                "sample {} of block at {start}: {v} vs {want}",
                f
            );
        }
    }
}

#[test]
fn render_across_blocks_equals_value_at() {
    let (_w, mut r) = lane(64);
    let (_w2, mut p) = lane(64);
    // ~16 beats at 133 BPM, 48 kHz, in odd-sized blocks, starting before the first point.
    check(&mut r, &mut p, 0, 4000, 37);
}

#[test]
fn many_segments_inside_one_block() {
    let (_w, mut r) = lane(1000);
    let (_w2, mut p) = lane(1000);
    let mut buf = [0.0f32; 64];
    assert!(r.render(-1.0, 0.25, &mut buf));
    for (f, v) in buf.iter().enumerate() {
        assert_eq!(*v, p.value_at(-1.0 + f as f64 * 0.25).unwrap());
    }
}

#[test]
fn jump_backward_resets_the_cursor() {
    let (_w, mut r) = lane(64);
    let (_w2, mut p) = lane(64);
    check(&mut r, &mut p, 200_000, 50, 64);
    check(&mut r, &mut p, 10_000, 50, 64); // locate back
    check(&mut r, &mut p, 300_000, 5, 64); // jump forward past many segments
    check(&mut r, &mut p, 250_000, 5, 64); // loop back
}

#[test]
fn publish_resets_the_cursor() {
    let (_w, mut r) = lane(64);
    let (_w2, mut p) = lane(64);
    check(&mut r, &mut p, 400_000, 10, 64);
    let (mut w, mut r2) = Lane::new(4);
    w.publish(&[Point::linear(0.0, 0.0), Point::linear(100.0, 1.0)])
        .unwrap();
    let mut buf = [0.0f32; 64];
    assert!(r2.render(90.0, 0.01, &mut buf));
    w.publish(&[Point::linear(0.0, 1.0), Point::linear(1.0, 0.0)])
        .unwrap();
    assert!(r2.render(0.5, 0.0, &mut buf));
    assert!(
        buf.iter().all(|v| *v == 0.5),
        "the shorter list is evaluated from scratch"
    );
}

#[test]
fn inactive_lanes_are_ignored() {
    let (w, mut r) = lane(8);
    assert!(r.active());
    w.set_active(false);
    assert!(!r.active());
    let mut buf = [7.0f32; 16];
    assert!(!r.render(0.0, 0.1, &mut buf));
    assert!(buf.iter().all(|v| *v == 7.0), "out untouched");
    assert_eq!(r.value_at(1.0), None);
    w.set_active(true);
    assert!(r.render(0.0, 0.1, &mut buf));
    assert!(r.value_at(1.0).is_some());
}

#[test]
fn transport_beats() {
    let t = Transport {
        playing: true,
        position: 48_000,
        tempo: 120.0,
        loop_region: None,
    };
    assert_eq!(t.beats_per_frame(48_000.0), 1.0 / 24_000.0);
    assert_eq!(t.beat(48_000.0), 2.0);
}

/// Block `k`'s value in [`held_per_block`].
fn held(k: usize) -> f32 {
    k as f32 / 1024.0
}

/// A value held per 512-frame block, written as a client writes it: each
/// block's start in beats from its seconds (`frames / rate · bpm / 60`),
/// with the value repeated at the next block's start so the envelope
/// steps there.
fn held_per_block(blocks: usize) -> Vec<Point> {
    let beat = |frame: usize| frame as f64 / RATE * 120.0 / 60.0;
    let mut points = Vec::new();
    for k in 0..blocks {
        points.push(Point::linear(beat(k * 512), held(k)));
        points.push(Point::linear(beat((k + 1) * 512), held(k)));
    }
    points
}

#[test]
fn a_step_on_a_frame_is_heard_on_that_frame() {
    // Whether a block start's beat rounds just under or just over the
    // point's, the step lands on the frame it was written for, never the
    // one after it.
    let blocks = 375;
    let (mut w, mut r) = Lane::new(2 * blocks);
    w.publish(&held_per_block(blocks)).unwrap();
    let t = Transport {
        playing: true,
        position: 0,
        tempo: 120.0,
        loop_region: None,
    };
    let step = t.beats_per_frame(RATE);
    let mut heard = vec![0.0f32; blocks * 512];
    for (b, out) in heard.chunks_mut(1024).enumerate() {
        let at = Transport {
            position: (b * 1024) as u64,
            ..t
        };
        assert!(r.render(at.beat(RATE), step, out));
    }
    let late: Vec<usize> = (1..blocks)
        .filter(|&k| heard[k * 512] != held(k))
        .map(|k| k * 512)
        .collect();
    assert!(late.is_empty(), "steps a frame late at frames {late:?}");
    for k in 1..blocks {
        assert_eq!(heard[k * 512 - 1], held(k - 1), "frame {}", k * 512 - 1);
    }
}
