//! Automation values: linear and curved segments against a reference,
//! the edges (before the first point, after the last, a single point, an
//! empty lane), steps, and refused point lists.

use bitdepth_engine::automation::{warp, Lane, Point, PublishError, CURVE_STEEPNESS};

/// Independent reference: `a + (b - a) · w(t)`, `w` the documented warp.
fn reference(a: Point, b: Point, beat: f64) -> f64 {
    let t = (beat - a.beat) / (b.beat - a.beat);
    let k = f64::from(a.curve) * CURVE_STEEPNESS;
    let w = if a.curve == 0.0 {
        t
    } else {
        ((k * t).exp() - 1.0) / (k.exp() - 1.0)
    };
    f64::from(a.value) + (f64::from(b.value) - f64::from(a.value)) * w
}

fn close(got: f32, want: f64) {
    assert!(
        (f64::from(got) - want).abs() < 1e-6,
        "got {got}, want {want}"
    );
}

#[test]
fn linear_and_curved_segments_match_the_reference() {
    let points = [
        Point::linear(0.0, 0.0),
        Point::curved(4.0, 1.0, 0.5),
        Point::curved(8.0, 0.2, -1.0),
        Point::curved(10.0, 0.9, 1.0),
        Point::linear(16.0, 0.4),
    ];
    let (mut w, mut r) = Lane::new(8);
    w.publish(&points).unwrap();
    for pair in points.windows(2) {
        for s in 0..=40 {
            let beat = pair[0].beat + (pair[1].beat - pair[0].beat) * f64::from(s) / 40.0;
            if beat >= pair[1].beat {
                continue;
            }
            close(r.value_at(beat).unwrap(), reference(pair[0], pair[1], beat));
        }
    }
    // Linear midpoint is exact.
    assert_eq!(r.value_at(2.0), Some(0.5));
}

#[test]
fn warp_is_monotonic_fixed_at_ends_and_sign_symmetric() {
    for c in [-1.0f32, -0.3, 0.0, 0.25, 1.0] {
        assert!(warp(0.0, c).abs() < 1e-12 && (warp(1.0, c) - 1.0).abs() < 1e-12);
        let mut prev = 0.0;
        for i in 1..=100 {
            let t = f64::from(i) / 100.0;
            let w = warp(t, c);
            assert!(w >= prev, "curve {c} not monotonic at {t}");
            assert!((warp(t, -c) - (1.0 - warp(1.0 - t, c))).abs() < 1e-12);
            prev = w;
        }
    }
    assert!(warp(0.5, 1.0) < 0.05 && warp(0.5, -1.0) > 0.95);
    assert_eq!(warp(0.3, 0.0), 0.3);
}

#[test]
fn edges_hold_the_end_values() {
    let (mut w, mut r) = Lane::new(4);
    assert_eq!(r.value_at(1.0), None, "empty lane");
    w.publish(&[Point::linear(0.5, 0.7)]).unwrap();
    for beat in [-10.0, 0.5, 3.0] {
        assert_eq!(r.value_at(beat), Some(0.7), "single point everywhere");
    }
    w.publish(&[Point::linear(2.0, 0.25), Point::linear(4.0, 0.75)])
        .unwrap();
    assert_eq!(r.value_at(-1.0), Some(0.25), "before the first");
    assert_eq!(r.value_at(2.0), Some(0.25));
    assert_eq!(r.value_at(4.0), Some(0.75), "at the last");
    assert_eq!(r.value_at(1e9), Some(0.75), "after the last");
    w.publish(&[]).unwrap();
    assert_eq!(r.value_at(3.0), None, "emptied again");
}

#[test]
fn equal_beats_make_a_step() {
    let (mut w, mut r) = Lane::new(4);
    w.publish(&[
        Point::linear(0.0, 0.0),
        Point::linear(1.0, 0.2),
        Point::linear(1.0, 0.8),
        Point::linear(2.0, 1.0),
    ])
    .unwrap();
    close(r.value_at(0.999_999).unwrap(), 0.199_999_8);
    assert_eq!(r.value_at(1.0), Some(0.8));
    close(r.value_at(1.5).unwrap(), 0.9);
}

#[test]
fn bad_lists_are_refused_and_the_old_list_kept() {
    let (mut w, mut r) = Lane::new(2);
    w.publish(&[Point::linear(0.0, 0.5)]).unwrap();
    let p = Point::linear;
    assert_eq!(
        w.publish(&[p(0.0, 0.0); 3]),
        Err(PublishError::TooManyPoints {
            len: 3,
            capacity: 2
        })
    );
    assert_eq!(
        w.publish(&[p(1.0, 0.0), p(0.5, 0.0)]),
        Err(PublishError::Unsorted { index: 1 })
    );
    assert_eq!(
        w.publish(&[p(f64::NAN, 0.0)]),
        Err(PublishError::Unsorted { index: 0 })
    );
    assert_eq!(
        w.publish(&[p(0.0, 0.0), p(1.0, 1.5)]),
        Err(PublishError::OutOfRange { index: 1 })
    );
    assert_eq!(
        w.publish(&[Point::curved(0.0, 0.0, -2.0)]),
        Err(PublishError::OutOfRange { index: 0 })
    );
    assert_eq!(r.value_at(0.0), Some(0.5));
}
