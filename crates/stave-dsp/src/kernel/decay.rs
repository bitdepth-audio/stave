//! How long a linear recursion rings: the [`Tail`] of `x ← A·x + b·u`,
//! `y = c·x` after a unit impulse, read from the whole response and not
//! from its slowest pole alone. A pole says how fast the ring falls, not
//! from how high (a gain stage rings longer above the floor than a
//! pad), nor that it reaches the output at all, and poles that coincide
//! ring longer than one of them.
//!
//! The energy left in the response once the state is `x` is `xᵀ·W·x`,
//! `W = Σₘ (Aᵀ)ᵐ·cᵀc·Aᵐ`. It only falls as the recursion runs, and no
//! later sample can exceed its square root. So the tail is the first
//! step at which it is under [`TAIL_FLOOR`]², found by bisection over
//! the powers `A^(2ʲ)`, which the same squarings that sum `W` provide.
//! `W` is carried as a triangular factor (`W = RᵀR`, by Householder QR)
//! so that the energy is a sum of squares: a state far below the
//! response's start still reads true.

use super::node::{Tail, TAIL_FLOOR};

/// Squarings of `A`: a tail of up to 2³² steps is counted, a longer one
/// is infinite.
const DOUBLINGS: usize = 32;

/// The scratch [`linear_tail`] needs for `n` states.
pub(crate) const fn scratch_len(n: usize) -> usize {
    (DOUBLINGS + 5) * n * n + 2 * n
}

/// The tail of the recursion `x ← A·x + b·u`, `y = c·x` (`a` row-major,
/// `n`×`n`), in its own steps: the steps after a unit impulse until the
/// energy left in `y` is under [`TAIL_FLOOR`]² (so every later sample is
/// under the floor). [`Tail::Infinite`] when the recursion does not
/// decay within 2³² steps. Allocation-free: `scratch` holds
/// [`scratch_len`]`(n)` values.
pub(crate) fn linear_tail(a: &[f64], b: &[f64], c: &[f64], n: usize, scratch: &mut [f64]) -> Tail {
    if n == 0 {
        return Tail::None;
    }
    let nn = n * n;
    let (powers, rest) = scratch[..scratch_len(n)].split_at_mut(DOUBLINGS * nn);
    let (p, rest) = rest.split_at_mut(nn);
    let (r, rest) = rest.split_at_mut(nn);
    let (stack, rest) = rest.split_at_mut(2 * nn);
    let (square, rest) = rest.split_at_mut(nn);
    let (u, v) = rest.split_at_mut(n);

    p.copy_from_slice(&a[..nn]);
    r.fill(0.0);
    r[..n].copy_from_slice(&c[..n]);
    let mut doublings = 0;
    while doublings < DOUBLINGS && p.iter().any(|&x| x != 0.0) {
        if !p.iter().all(|x| x.is_finite()) {
            return Tail::Infinite;
        }
        powers[doublings * nn..(doublings + 1) * nn].copy_from_slice(p);
        doublings += 1;
        // W ← W + Pᵀ·W·P, as R ← the triangle of [R; R·P].
        let (top, bottom) = stack.split_at_mut(nn);
        top.copy_from_slice(r);
        product(r, p, n, n, bottom);
        triangle(stack, n);
        r.copy_from_slice(&stack[..nn]);
        if !r.iter().all(|x| x.is_finite()) {
            return Tail::Infinite;
        }
        product(p, p, n, n, square);
        p.copy_from_slice(square);
    }

    let floor = TAIL_FLOOR * TAIL_FLOOR;
    // ‖R·x‖²: the energy left once the state is x.
    let left = |x: &[f64]| {
        (0..n)
            .map(|i| {
                let y: f64 = (i..n).map(|j| r[i * n + j] * x[j]).sum();
                y * y
            })
            .sum::<f64>()
    };
    u.copy_from_slice(&b[..n]);
    if left(u) <= floor {
        return Tail::None;
    }
    // The last step that leaves more than the floor: each power is taken
    // when the state after it still does.
    let mut steps = 0u64;
    for j in (0..doublings).rev() {
        product(&powers[j * nn..(j + 1) * nn], u, n, 1, v);
        if left(v) > floor {
            u.copy_from_slice(v);
            steps += 1 << j;
        }
    }
    if steps + 1 >= 1 << DOUBLINGS {
        Tail::Infinite
    } else {
        Tail::samples((steps + 1) as u32)
    }
}

/// `out = a·b`: `a` `n`×`n`, `b` and `out` `n`×`m`, row-major.
fn product(a: &[f64], b: &[f64], n: usize, m: usize, out: &mut [f64]) {
    out.fill(0.0);
    for i in 0..n {
        for k in 0..n {
            let x = a[i * n + k];
            if x != 0.0 {
                for j in 0..m {
                    out[i * m + j] += x * b[k * m + j];
                }
            }
        }
    }
}

/// Reduce the `2n`×`n` row-major `stack` to its upper triangle by
/// Householder reflections: on return its top `n` rows are `R` with
/// `RᵀR = stackᵀ·stack`.
fn triangle(stack: &mut [f64], n: usize) {
    let rows = 2 * n;
    for k in 0..n {
        let norm = (k..rows)
            .map(|i| stack[i * n + k] * stack[i * n + k])
            .sum::<f64>()
            .sqrt();
        if norm == 0.0 || !norm.is_finite() {
            continue;
        }
        let alpha = if stack[k * n + k] > 0.0 { -norm } else { norm };
        stack[k * n + k] -= alpha;
        let vv: f64 = (k..rows).map(|i| stack[i * n + k] * stack[i * n + k]).sum();
        for j in k + 1..n {
            let dot: f64 = (k..rows).map(|i| stack[i * n + k] * stack[i * n + j]).sum();
            let f = 2.0 * dot / vv;
            for i in k..rows {
                stack[i * n + j] -= f * stack[i * n + k];
            }
        }
        stack[k * n + k] = alpha;
        for i in k + 1..rows {
            stack[i * n + k] = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The last sample above the floor of the recursion's impulse
    /// response, run a step at a time.
    fn rang(a: &[f64], b: &[f64], c: &[f64], n: usize, steps: usize) -> usize {
        let mut x = b.to_vec();
        let mut last = 0;
        for k in 1..=steps {
            let y: f64 = c.iter().zip(&x).map(|(c, x)| c * x).sum();
            if y.abs() > TAIL_FLOOR {
                last = k;
            }
            let mut next = vec![0.0; n];
            for i in 0..n {
                next[i] = a[i * n..(i + 1) * n]
                    .iter()
                    .zip(&x)
                    .map(|(a, x)| a * x)
                    .sum();
            }
            x = next;
        }
        last
    }

    fn tail(a: &[f64], b: &[f64], c: &[f64], n: usize) -> Tail {
        linear_tail(a, b, c, n, &mut vec![0.0; scratch_len(n)])
    }

    /// `m` one-poles of radius `r` in cascade, the last one's state out.
    fn cascade(m: usize, r: f64, gain: f64) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let mut a = vec![0.0; m * m];
        for i in 0..m {
            a[i * m + i] = r;
            if i > 0 {
                a[i * m + i - 1] = 1.0;
            }
        }
        let (mut b, mut c) = (vec![0.0; m], vec![0.0; m]);
        b[0] = gain;
        c[m - 1] = 1.0;
        (a, b, c)
    }

    #[test]
    fn the_tail_covers_the_ring_and_is_no_guess() {
        // One pole and four that coincide; quiet, unity and loud; a
        // resonant pair; a slow pole the output never sees.
        let mut cases = Vec::new();
        for m in [1, 4] {
            for gain in [1e-3, 1.0, 1e3] {
                for r in [0.5, 0.9, 0.999] {
                    cases.push((
                        format!("{m} poles at {r}, gain {gain}"),
                        cascade(m, r, gain),
                        m,
                    ));
                }
            }
        }
        let (radius, angle) = (0.9995f64, 0.3f64);
        cases.push((
            "a resonant pair".into(),
            (
                vec![2.0 * radius * angle.cos(), -radius * radius, 1.0, 0.0],
                vec![1.0, 0.0],
                vec![1.0, 0.0],
            ),
            2,
        ));
        cases.push((
            "a slow pole off the output".into(),
            (vec![0.5, 0.0, 0.0, 0.99999], vec![1.0, 1.0], vec![1.0, 0.0]),
            2,
        ));
        for (name, (a, b, c), n) in cases {
            let Tail::Samples(reported) = tail(&a, &b, &c, n) else {
                panic!("{name}: no finite tail");
            };
            let reported = reported as usize;
            let rang = rang(&a, &b, &c, n, 4 * reported + 64);
            assert!(rang <= reported, "{name}: rang {rang} past {reported}");
            assert!(
                reported <= 2 * rang + 8,
                "{name}: reports {reported} for a {rang}-sample ring"
            );
        }
    }

    #[test]
    fn a_recursion_that_does_not_decay_has_no_end() {
        for r in [1.0, 1.001, 2.0] {
            let (a, b, c) = cascade(2, r, 1.0);
            assert_eq!(tail(&a, &b, &c, 2), Tail::Infinite, "{r}");
        }
        // Under the floor from the start, and no state at all.
        let (a, b, c) = cascade(1, 0.5, 1e-9);
        assert_eq!(tail(&a, &b, &c, 1), Tail::None);
        assert_eq!(tail(&[], &[], &[], 0), Tail::None);
    }
}
