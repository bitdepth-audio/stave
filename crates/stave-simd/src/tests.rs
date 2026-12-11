use super::*;

/// Values across the scale, both signs, with subnormals and zeros among
/// them: where a different order or a fused multiply-add would round
/// differently.
fn values(seed: u32, n: usize) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|i| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let unit = (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
            match i % 7 {
                0 => unit * 1e-39,
                1 => 0.0,
                2 => unit * 3e4,
                _ => unit,
            }
        })
        .collect()
}

/// The dispatched form against the reference, to the bit: every length
/// to 67, both slices at odd offsets from their allocation, and slices
/// of different lengths.
#[test]
fn dot4_is_the_reference_to_the_bit() {
    let x = values(1, 80);
    let taps = values(2, 80);
    for n in 0..=67 {
        for (ox, ot) in [(0, 0), (1, 3), (3, 1), (5, 2), (7, 7)] {
            let (x, taps) = (&x[ox..ox + n], &taps[ot..ot + n]);
            assert_eq!(
                dot4(x, taps).to_bits(),
                portable::dot4(x, taps).to_bits(),
                "n {n}, offsets {ox} {ot}"
            );
        }
        let longer = &taps[..n + 3];
        assert_eq!(
            dot4(&x[..n], longer).to_bits(),
            portable::dot4(&x[..n], longer).to_bits()
        );
    }
}

/// The reference is its stated order: product `k` into partial
/// `k mod 4`, the partials added pairwise.
#[test]
fn the_reference_adds_in_four_partials() {
    let x = values(3, 11);
    let taps = values(4, 11);
    let mut parts = [0.0f32; 4];
    for k in 0..11 {
        parts[k % 4] += taps[k] * x[k];
    }
    let expected = (parts[0] + parts[1]) + (parts[2] + parts[3]);
    assert_eq!(portable::dot4(&x, &taps).to_bits(), expected.to_bits());
    assert_eq!(portable::dot4(&[], &[]).to_bits(), 0.0f32.to_bits());
}

/// A level runs its body, and the baseline is the baseline.
#[test]
fn levels_run_their_body() {
    struct Triple<'a>(&'a [f32]);
    impl Body for Triple<'_> {
        type Output = f32;
        #[inline(always)]
        fn run(self) -> f32 {
            self.0.iter().map(|v| v * 3.0).sum()
        }
    }
    let x = values(5, 64);
    let wide = Level::detect();
    assert_eq!(
        wide.run(Triple(&x)).to_bits(),
        Level::BASELINE.run(Triple(&x)).to_bits()
    );
    assert!(!Level::BASELINE.is_wide());
    #[cfg(not(target_arch = "x86_64"))]
    assert!(!wide.is_wide());
}
