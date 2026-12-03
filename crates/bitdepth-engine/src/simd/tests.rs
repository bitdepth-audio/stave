//! NEON kernels equal the scalar reference bit for bit.

use super::{neon, scalar};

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
fn add_matches_scalar() {
    for (k, &n) in LENS.iter().enumerate() {
        let src = signal(n, k as u32 + 1);
        let mut a = signal(n, k as u32 + 100);
        let mut b = a.clone();
        neon::add(&mut a, &src);
        scalar::add(&mut b, &src);
        assert_eq!(bits(&a), bits(&b), "len {n}");
    }
}

#[test]
fn gain_add_matches_scalar() {
    for (k, &n) in LENS.iter().enumerate() {
        let src = signal(n, k as u32 + 7);
        let mut a = signal(n, k as u32 + 200);
        let mut b = a.clone();
        neon::gain_add(&mut a, &src, 0.731);
        scalar::gain_add(&mut b, &src, 0.731);
        assert_eq!(bits(&a), bits(&b), "len {n}");
    }
}

#[test]
fn gain_matches_scalar() {
    for (k, &n) in LENS.iter().enumerate() {
        let src = signal(n, k as u32 + 9);
        let mut a = vec![0.0; n];
        let mut b = vec![0.0; n];
        neon::gain(&mut a, &src, -1.37);
        scalar::gain(&mut b, &src, -1.37);
        assert_eq!(bits(&a), bits(&b), "len {n}");
    }
}

#[test]
fn peak_matches_scalar() {
    for (k, &n) in LENS.iter().enumerate() {
        let src = signal(n, k as u32 + 11);
        assert_eq!(
            neon::peak(&src).to_bits(),
            scalar::peak(&src).to_bits(),
            "len {n}"
        );
    }
    let mut spike = vec![0.0f32; 37];
    spike[36] = -3.5;
    assert_eq!(neon::peak(&spike), 3.5);
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}
