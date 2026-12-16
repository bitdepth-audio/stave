//! The eigenvalues of a small dense real matrix (a circuit's state
//! matrix: its poles), off the audio path: balanced, reduced to
//! Hessenberg form by elimination, then the shifted QR algorithm with
//! Francis's double step (Wilkinson & Reinsch, *Handbook for Automatic
//! Computation II*, `balance`, `elmhes` and `hqr`).

use super::matrix::Phasor;

/// The eigenvalues of the `n`×`n` row-major `a`, in no order; `None`
/// when an entry is not finite or the iteration does not converge (30
/// sweeps an eigenvalue).
pub(crate) fn eigenvalues(a: &[f64], n: usize) -> Option<Vec<Phasor>> {
    let mut h = a[..n * n].to_vec();
    if !h.iter().all(|x| x.is_finite()) {
        return None;
    }
    balance(&mut h, n);
    hessenberg(&mut h, n);
    qr(&mut h, n)
}

/// Scale rows and columns by powers of two until each row's norm is
/// near its column's (a similarity: the eigenvalues stay, the rounding
/// error of what follows falls with the matrix's norm).
fn balance(a: &mut [f64], n: usize) {
    loop {
        let mut done = true;
        for i in 0..n {
            let (mut r, mut c) = (0.0f64, 0.0f64);
            for j in (0..n).filter(|&j| j != i) {
                c += a[j * n + i].abs();
                r += a[i * n + j].abs();
            }
            if c == 0.0 || r == 0.0 {
                continue;
            }
            let (mut f, sum) = (1.0f64, c + r);
            while c < r / 2.0 {
                f *= 2.0;
                c *= 4.0;
            }
            while c > r * 2.0 {
                f /= 2.0;
                c /= 4.0;
            }
            if (c + r) / f < 0.95 * sum {
                done = false;
                for j in 0..n {
                    a[i * n + j] /= f;
                }
                for j in 0..n {
                    a[j * n + i] *= f;
                }
            }
        }
        if done {
            return;
        }
    }
}

/// Reduce `a` to upper Hessenberg form by stabilised elimination (a
/// similarity), zeros below the subdiagonal.
fn hessenberg(a: &mut [f64], n: usize) {
    for m in 1..n.saturating_sub(1) {
        let (mut x, mut pivot) = (0.0f64, m);
        for j in m..n {
            if a[j * n + m - 1].abs() > x.abs() {
                x = a[j * n + m - 1];
                pivot = j;
            }
        }
        if pivot != m {
            for j in m - 1..n {
                a.swap(pivot * n + j, m * n + j);
            }
            for j in 0..n {
                a.swap(j * n + pivot, j * n + m);
            }
        }
        if x != 0.0 {
            for i in m + 1..n {
                let y = a[i * n + m - 1] / x;
                if y != 0.0 {
                    for j in m - 1..n {
                        a[i * n + j] -= y * a[m * n + j];
                    }
                    for j in 0..n {
                        a[j * n + m] += y * a[j * n + i];
                    }
                }
            }
        }
    }
    for i in 2..n {
        for j in 0..i - 1 {
            a[i * n + j] = 0.0;
        }
    }
}

/// `|a|` with the sign of `b`.
fn sign(a: f64, b: f64) -> f64 {
    if b >= 0.0 {
        a.abs()
    } else {
        -a.abs()
    }
}

/// The eigenvalues of the upper Hessenberg `a` (destroyed).
fn qr(a: &mut [f64], n: usize) -> Option<Vec<Phasor>> {
    let at = |i: usize, j: usize| i * n + j;
    let mut out = Vec::with_capacity(n);
    let norm: f64 = (0..n)
        .flat_map(|i| (i.saturating_sub(1)..n).map(move |j| (i, j)))
        .map(|(i, j)| a[at(i, j)].abs())
        .sum();
    // The active block ends at row `end − 1`; `shift` is what the
    // exceptional shifts have taken off the diagonal.
    let (mut end, mut shift) = (n, 0.0f64);
    while end > 0 {
        let last = end - 1;
        let mut sweeps = 0;
        loop {
            // The block's start: the lowest negligible subdiagonal.
            let mut l = last;
            while l > 0 {
                let mut s = a[at(l - 1, l - 1)].abs() + a[at(l, l)].abs();
                if s == 0.0 {
                    s = norm;
                }
                if a[at(l, l - 1)].abs() <= f64::EPSILON * s {
                    a[at(l, l - 1)] = 0.0;
                    break;
                }
                l -= 1;
            }
            let mut x = a[at(last, last)];
            if l == last {
                // One real eigenvalue.
                out.push(Phasor::new(x + shift, 0.0));
                end -= 1;
                break;
            }
            let mut y = a[at(last - 1, last - 1)];
            let mut w = a[at(last, last - 1)] * a[at(last - 1, last)];
            if l == last - 1 {
                // A 2×2 block: two real eigenvalues or a pair.
                let p = 0.5 * (y - x);
                let q = p * p + w;
                let z = q.abs().sqrt();
                x += shift;
                if q >= 0.0 {
                    let z = p + sign(z, p);
                    out.push(Phasor::new(x + z, 0.0));
                    out.push(Phasor::new(if z != 0.0 { x - w / z } else { x + z }, 0.0));
                } else {
                    out.push(Phasor::new(x + p, z));
                    out.push(Phasor::new(x + p, -z));
                }
                end -= 2;
                break;
            }
            if sweeps == 30 {
                return None;
            }
            if sweeps == 10 || sweeps == 20 {
                // An exceptional shift.
                shift += x;
                for i in 0..end {
                    a[at(i, i)] -= x;
                }
                let s = a[at(last, last - 1)].abs() + a[at(last - 1, last - 2)].abs();
                x = 0.75 * s;
                y = x;
                w = -0.4375 * s * s;
            }
            sweeps += 1;
            // Where the double step may start: two small subdiagonals
            // in a row.
            let (mut p, mut q, mut r);
            let mut m = last - 2;
            loop {
                let z = a[at(m, m)];
                let (rr, ss) = (x - z, y - z);
                p = (rr * ss - w) / a[at(m + 1, m)] + a[at(m, m + 1)];
                q = a[at(m + 1, m + 1)] - z - rr - ss;
                r = a[at(m + 2, m + 1)];
                let s = p.abs() + q.abs() + r.abs();
                p /= s;
                q /= s;
                r /= s;
                if m == l {
                    break;
                }
                let u = a[at(m, m - 1)].abs() * (q.abs() + r.abs());
                let v = p.abs() * (a[at(m - 1, m - 1)].abs() + z.abs() + a[at(m + 1, m + 1)].abs());
                if u <= f64::EPSILON * v {
                    break;
                }
                m -= 1;
            }
            for i in m..last - 1 {
                a[at(i + 2, i)] = 0.0;
                if i != m {
                    a[at(i + 2, i - 1)] = 0.0;
                }
            }
            // The double QR step on rows l..=last and columns m..=last.
            for k in m..last {
                if k != m {
                    p = a[at(k, k - 1)];
                    q = a[at(k + 1, k - 1)];
                    r = if k + 1 != last {
                        a[at(k + 2, k - 1)]
                    } else {
                        0.0
                    };
                    x = p.abs() + q.abs() + r.abs();
                    if x != 0.0 {
                        p /= x;
                        q /= x;
                        r /= x;
                    }
                }
                let s = sign((p * p + q * q + r * r).sqrt(), p);
                if s == 0.0 {
                    continue;
                }
                if k == m {
                    if l != m {
                        a[at(k, k - 1)] = -a[at(k, k - 1)];
                    }
                } else {
                    a[at(k, k - 1)] = -s * x;
                }
                p += s;
                x = p / s;
                y = q / s;
                let z = r / s;
                q /= p;
                r /= p;
                for j in k..end {
                    let mut t = a[at(k, j)] + q * a[at(k + 1, j)];
                    if k + 1 != last {
                        t += r * a[at(k + 2, j)];
                        a[at(k + 2, j)] -= t * z;
                    }
                    a[at(k + 1, j)] -= t * y;
                    a[at(k, j)] -= t * x;
                }
                let bottom = if last < k + 3 { last } else { k + 3 };
                for i in l..=bottom {
                    let mut t = x * a[at(i, k)] + y * a[at(i, k + 1)];
                    if k + 1 != last {
                        t += z * a[at(i, k + 2)];
                        a[at(i, k + 2)] -= t * r;
                    }
                    a[at(i, k + 1)] -= t * q;
                    a[at(i, k)] -= t;
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each of `want` is among `got` once, within `tolerance`.
    fn same(got: &[Phasor], want: &[(f64, f64)], tolerance: f64) {
        assert_eq!(got.len(), want.len(), "{got:?}");
        let mut left: Vec<Phasor> = got.to_vec();
        for &(re, im) in want {
            let nearest = (0..left.len())
                .min_by(|&i, &j| {
                    let d = |k: usize| (left[k].re - re).hypot(left[k].im - im);
                    d(i).total_cmp(&d(j))
                })
                .unwrap();
            let z = left.swap_remove(nearest);
            assert!(
                (z.re - re).hypot(z.im - im) <= tolerance,
                "{re} + {im}i is not among {got:?}"
            );
        }
    }

    /// `d⁻¹·(l·t·l⁻¹)·d`: the triangular `t` under an elimination-like
    /// similarity and a bad scaling, so the eigenvalues are `t`'s.
    fn disguised(blocks: &[(f64, f64)], scale: f64) -> (Vec<f64>, usize) {
        // 2×2 rotation-scalings for the pairs, 1×1 for the reals, and
        // ones above them to couple the blocks.
        let n: usize = blocks
            .iter()
            .map(|&(_, im)| if im == 0.0 { 1 } else { 2 })
            .sum();
        let mut t = vec![0.0; n * n];
        let mut at = 0;
        for &(re, im) in blocks {
            if im == 0.0 {
                t[at * n + at] = re;
                at += 1;
            } else {
                t[at * n + at] = re;
                t[at * n + at + 1] = -im;
                t[(at + 1) * n + at] = im;
                t[(at + 1) * n + at + 1] = re;
                at += 2;
            }
            for j in at..n {
                t[(at - 1) * n + j] = 1.0;
            }
        }
        // l = I + a strictly lower pattern; l⁻¹ by forward substitution.
        let lower = |i: usize, j: usize| {
            if i > j {
                0.3 + 0.1 * ((i + 2 * j) % 5) as f64
            } else {
                0.0
            }
        };
        let mut a = vec![0.0; n * n];
        // a = l·t
        for i in 0..n {
            for j in 0..n {
                a[i * n + j] =
                    t[i * n + j] + (0..i).map(|k| lower(i, k) * t[k * n + j]).sum::<f64>();
            }
        }
        // a ← a·l⁻¹: solve x·l = a row by row, from the last column.
        for i in 0..n {
            for j in (0..n).rev() {
                let s: f64 = (j + 1..n).map(|k| a[i * n + k] * lower(k, j)).sum();
                a[i * n + j] -= s;
            }
        }
        for i in 0..n {
            for j in 0..n {
                a[i * n + j] *= scale.powi(j as i32 - i as i32);
            }
        }
        (a, n)
    }

    #[test]
    fn eigenvalues_of_known_matrices() {
        // A companion matrix: the roots of (z − 0.5)(z + 0.25)(z² − z + 0.5).
        let companion = [
            1.25, -0.625, 0.0, 0.0625, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        same(
            &eigenvalues(&companion, 4).unwrap(),
            &[(0.5, 0.0), (-0.25, 0.0), (0.5, 0.5), (0.5, -0.5)],
            1e-12,
        );
        // Poles close to the circle, a pair, one near −1, well and badly
        // scaled.
        let poles = [
            (0.999_99, 0.0),
            (0.9, 0.3),
            (-0.999_999, 0.0),
            (0.2, 0.0),
            (0.999, 0.01),
            (0.5, 0.0),
        ];
        let mut want = Vec::new();
        for &(re, im) in &poles {
            want.push((re, im));
            if im != 0.0 {
                want.push((re, -im));
            }
        }
        for scale in [1.0, 30.0] {
            let (a, n) = disguised(&poles, scale);
            same(&eigenvalues(&a, n).unwrap(), &want, 1e-8);
        }
        same(&eigenvalues(&[3.0], 1).unwrap(), &[(3.0, 0.0)], 0.0);
        assert!(eigenvalues(&[], 0).unwrap().is_empty());
        assert!(eigenvalues(&[f64::NAN], 1).is_none());
    }
}
