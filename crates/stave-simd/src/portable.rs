//! The reference form of every kernel: plain scalar code whose order of
//! operations is the kernel's definition. Every target's form is held to
//! it bit for bit.

/// [`crate::dot4`]'s definition.
pub fn dot4(x: &[f32], taps: &[f32]) -> f32 {
    let n = x.len().min(taps.len());
    let whole = n - n % 4;
    let mut parts = [0.0f32; 4];
    for (k, (x, tap)) in x[..whole].iter().zip(&taps[..whole]).enumerate() {
        parts[k % 4] += tap * x;
    }
    crate::finish(parts, &x[whole..n], &taps[whole..n])
}
