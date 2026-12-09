//! **History** — the newest samples of a signal as one slice, for a
//! direct-form FIR to run its taps down.

/// The newest `len` samples, contiguous: each is stored twice, `len`
/// apart, so the window that ends at the newest never wraps and a dot
/// product against the taps (stored oldest first) is one pass over two
/// slices.
#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    line: Vec<f64>,
    at: usize,
}

impl History {
    /// `len` samples of silence (allocates).
    pub fn new(len: usize) -> Self {
        Self {
            line: vec![0.0; 2 * len],
            at: 0,
        }
    }

    /// Every sample set to `v`: silence, or at rest under a constant.
    pub fn fill(&mut self, v: f64) {
        self.line.fill(v);
        self.at = 0;
    }

    /// Store `x`; the newest `len` samples, oldest first, `x` last.
    #[inline]
    pub fn push(&mut self, x: f64) -> &[f64] {
        let n = self.line.len() / 2;
        self.line[self.at] = x;
        self.line[self.at + n] = x;
        self.at = if self.at + 1 == n { 0 } else { self.at + 1 };
        &self.line[self.at..self.at + n]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_the_newest_samples_oldest_first() {
        let mut h = History::new(5);
        for i in 1..=23 {
            let got = h.push(f64::from(i)).to_vec();
            let want: Vec<f64> = (i - 4..=i).map(|k| f64::from(k.max(0))).collect();
            assert_eq!(got, want);
        }
        h.fill(2.0);
        assert_eq!(h.push(7.0), [2.0, 2.0, 2.0, 2.0, 7.0]);
    }
}
