//! `render`, `value_at` and `Automated`'s blocks never allocate
//! (assert_no_alloc), including right after a publish and a jump.

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use bitdepth_engine::automation::{Automated, Lane, Point};
use bitdepth_engine::Transport;

#[global_allocator]
static A: AllocDisabler = AllocDisabler;

#[test]
fn reading_never_allocates() {
    let (mut w, mut r) = Lane::new(256);
    let points: Vec<Point> = (0..256)
        .map(|i| Point::curved(f64::from(i), (i % 2) as f32, 0.5))
        .collect();
    w.publish(&points).unwrap();
    let mut buf = [0.0f32; 64];
    assert_no_alloc(|| {
        for b in 0..1000 {
            assert!(r.render(f64::from(b) * 0.2, 0.2 / 64.0, &mut buf));
            assert!(r.value_at(f64::from(b)).is_some());
        }
        assert!(r.render(3.0, 0.01, &mut buf)); // jump back
    });
    w.publish(&points[..10]).unwrap();
    let mut auto = Automated::new(r);
    auto.prepare(64);
    let t = Transport {
        playing: true,
        position: 96_000,
        tempo: 120.0,
        loop_region: None,
    };
    let parked = Transport {
        playing: false,
        ..t
    };
    assert_no_alloc(|| {
        assert!(auto.block(&t, 48_000.0, 64).is_some());
        assert!(auto.block(&parked, 48_000.0, 64).is_none());
        let held = auto.block_or_held(&parked, 48_000.0, 64).expect("held");
        assert!(held.iter().all(|v| *v == held[0]));
    });
}
