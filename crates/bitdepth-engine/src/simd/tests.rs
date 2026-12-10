//! The kernels against their definitions, at every length class the
//! vectoriser splits a slice into.

use super::{add, gain, peak};

fn signal(len: usize, seed: u32) -> Vec<f32> {
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32) * 4.0 - 2.0
        })
        .collect()
}

const LENS: [usize; 9] = [0, 1, 3, 7, 8, 9, 31, 64, 513];

#[test]
fn add_is_the_sum_sample_by_sample() {
    for (k, &n) in LENS.iter().enumerate() {
        let src = signal(n, k as u32 + 1);
        let before = signal(n, k as u32 + 100);
        let mut dst = before.clone();
        add(&mut dst, &src);
        let sum: Vec<f32> = before.iter().zip(&src).map(|(d, s)| d + s).collect();
        assert_eq!(bits(&dst), bits(&sum), "len {n}");
    }
}

#[test]
fn gain_is_the_product_sample_by_sample() {
    for (k, &n) in LENS.iter().enumerate() {
        let src = signal(n, k as u32 + 9);
        let mut dst = vec![0.0; n];
        gain(&mut dst, &src, -1.37);
        let product: Vec<f32> = src.iter().map(|s| s * -1.37).collect();
        assert_eq!(bits(&dst), bits(&product), "len {n}");
    }
}

#[test]
fn add_and_gain_stop_at_the_shorter_slice() {
    let src = signal(9, 3);
    let mut dst = vec![1.0f32; 31];
    add(&mut dst, &src);
    assert!(dst[9..].iter().all(|&x| x == 1.0));
    gain(&mut dst, &src, 2.0);
    assert!(dst[9..].iter().all(|&x| x == 1.0));
    let mut short = vec![0.0f32; 3];
    gain(&mut short, &src, 2.0);
    assert_eq!(short, [src[0] * 2.0, src[1] * 2.0, src[2] * 2.0]);
}

#[test]
fn peak_is_the_largest_magnitude() {
    for (k, &n) in LENS.iter().enumerate() {
        let src = signal(n, k as u32 + 11);
        let largest = src.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert_eq!(peak(&src).to_bits(), largest.to_bits(), "len {n}");
        // One sample above the rest, at every position, either sign.
        for at in 0..n {
            for spike in [3.5f32, -3.5] {
                let mut src = src.clone();
                src[at] = spike;
                assert_eq!(peak(&src), 3.5, "len {n}, {spike} at {at}");
            }
        }
    }
    assert_eq!(peak(&[-0.0; 37]).to_bits(), 0.0f32.to_bits());
    let subnormal = f32::from_bits(1);
    assert_eq!(peak(&[0.0, -subnormal, 0.0]), subnormal);
}

/// A buffer that holds a NaN or an infinity is never silent: its peak is
/// that value, wherever the sample sits and whatever the length.
#[test]
fn peak_of_a_buffer_holding_a_nan_or_an_infinity_is_that_value() {
    let negative_nan = f32::from_bits(f32::NAN.to_bits() | 1 << 31);
    for (k, &n) in LENS.iter().enumerate() {
        for background in [vec![0.0f32; n], signal(n, k as u32 + 20)] {
            for at in 0..n {
                for nan in [f32::NAN, negative_nan] {
                    let mut src = background.clone();
                    src[at] = nan;
                    assert!(peak(&src).is_nan(), "len {n}, NaN at {at}");
                    // A NaN outranks an infinity, before it or after.
                    for inf_at in 0..n {
                        if inf_at != at {
                            src[inf_at] = f32::INFINITY;
                            assert!(peak(&src).is_nan(), "len {n}, NaN {at}, inf {inf_at}");
                            src[inf_at] = background[inf_at];
                        }
                    }
                }
                for inf in [f32::INFINITY, f32::NEG_INFINITY] {
                    let mut src = background.clone();
                    src[at] = inf;
                    assert_eq!(peak(&src), f32::INFINITY, "len {n}, {inf} at {at}");
                }
            }
        }
        assert!(
            peak(&vec![f32::NAN; n]).is_nan() || n == 0,
            "len {n}, all NaN"
        );
    }
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// The kernels as the schedule runs them, inside its `Level` (x86-64-v3
/// where the processor has AVX2), and at the baseline: the same bits,
/// at every length class and offsets 0 to 3.
#[test]
fn levels_agree_to_the_bit() {
    use stave_simd::{Body, Level};
    struct Kernels<'a> {
        dst: &'a mut [f32],
        src: &'a [f32],
    }
    impl Body for Kernels<'_> {
        type Output = f32;
        #[inline(always)]
        fn run(self) -> f32 {
            add(self.dst, self.src);
            let p = peak(self.dst);
            gain(self.dst, self.src, -0.71);
            p.max(peak(self.dst))
        }
    }
    let (wide, base) = (Level::detect(), Level::BASELINE);
    for (k, &n) in LENS.iter().enumerate() {
        for offset in 0..4 {
            let src = signal(n + offset, k as u32 + 30);
            let start = signal(n + offset, k as u32 + 40);
            let (mut a, mut b) = (start.clone(), start);
            let pa = wide.run(Kernels {
                dst: &mut a[offset..],
                src: &src[offset..],
            });
            let pb = base.run(Kernels {
                dst: &mut b[offset..],
                src: &src[offset..],
            });
            assert_eq!(bits(&a), bits(&b), "len {n}, offset {offset}");
            assert_eq!(pa.to_bits(), pb.to_bits(), "len {n}, offset {offset}");
        }
    }
}
