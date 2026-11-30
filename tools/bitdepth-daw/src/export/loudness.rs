//! Loudness and true peak, per ITU-R BS.1770-4 (EBU R128's measures):
//! integrated loudness in LUFS (K-weighting, 400 ms blocks overlapping
//! by 75 %, an absolute gate at −70 LUFS and a relative gate 10 LU below
//! the absolutely-gated level) and true peak in dBTP (4× oversampled,
//! Annex 2). Every channel weighs 1, as for left and right.

use std::f64::consts::PI;

/// A measured mix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loudness {
    /// Integrated loudness, LUFS (−∞ for silence).
    pub integrated: f64,
    /// True peak, dBTP (−∞ for silence).
    pub true_peak: f64,
}

impl Loudness {
    /// Measure `channels` (equal lengths) at `sample_rate`.
    pub fn measure(channels: &[Vec<f32>], sample_rate: f64) -> Loudness {
        Loudness { integrated: integrated(channels, sample_rate), true_peak: true_peak(channels) }
    }
}

/// A biquad (direct form I), coefficients normalised by a0.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    /// x[n-1], x[n-2], y[n-1], y[n-2].
    z: [f64; 4],
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Biquad { b, a, z: [0.0; 4] }
    }

    fn tick(&mut self, x: f64) -> f64 {
        let [x1, x2, y1, y2] = self.z;
        let y = self.b[0] * x + self.b[1] * x1 + self.b[2] * x2 - self.a[0] * y1 - self.a[1] * y2;
        self.z = [x, x1, y, y1];
        y
    }
}

/// The K-weighting pre-filter (a high shelf modelling the head) at
/// `fs`, designed so that at 48 kHz it is the standard's table.
fn shelf(fs: f64) -> Biquad {
    let (f0, g, q) = (1_681.974_450_955_533, 3.999_843_853_973_347, 0.707_175_236_955_419_6);
    let k = (PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    Biquad::new([(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0], [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0])
}

/// The K-weighting RLB high-pass at `fs`.
fn highpass(fs: f64) -> Biquad {
    let (f0, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
    let k = (PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    Biquad::new([1.0, -2.0, 1.0], [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0])
}

fn lufs(mean_square: f64) -> f64 {
    if mean_square > 0.0 { -0.691 + 10.0 * mean_square.log10() } else { f64::NEG_INFINITY }
}

/// Integrated loudness, LUFS.
pub fn integrated(channels: &[Vec<f32>], fs: f64) -> f64 {
    let n = channels.iter().map(Vec::len).min().unwrap_or(0);
    let hop = (fs * 0.1).round() as usize;
    if hop == 0 || n < hop * 4 {
        return f64::NEG_INFINITY;
    }
    // Energy of each 100 ms hop, summed over channels; a block is four hops.
    let hops = n / hop;
    let mut energy = vec![0.0f64; hops];
    for ch in channels {
        let (mut pre, mut rlb) = (shelf(fs), highpass(fs));
        for (h, e) in energy.iter_mut().enumerate() {
            *e += ch[h * hop..(h + 1) * hop].iter().map(|&x| rlb.tick(pre.tick(f64::from(x))).powi(2)).sum::<f64>();
        }
    }
    let per_block = (hop * 4) as f64;
    let blocks: Vec<f64> = energy.windows(4).map(|w| w.iter().sum::<f64>() / per_block).collect();
    let mean = |gate: f64| {
        let kept: Vec<f64> = blocks.iter().copied().filter(|&z| lufs(z) > gate).collect();
        (!kept.is_empty()).then(|| kept.iter().sum::<f64>() / kept.len() as f64)
    };
    let Some(absolute) = mean(-70.0) else { return f64::NEG_INFINITY };
    let relative = lufs(absolute) - 10.0;
    mean(relative.max(-70.0)).map_or(f64::NEG_INFINITY, lufs)
}

/// Oversampling factor for true peak.
const OVER: usize = 4;
/// Taps per polyphase branch.
const TAPS: usize = 16;

/// The interpolator: a Blackman-windowed sinc low-pass at the original
/// Nyquist, split into `OVER` phases of `TAPS` taps.
fn phases() -> [[f64; TAPS]; OVER] {
    let len = OVER * TAPS;
    let centre = (len - 1) as f64 / 2.0;
    let mut h = [[0.0; TAPS]; OVER];
    for i in 0..len {
        let t = (i as f64 - centre) / OVER as f64;
        let sinc = if t == 0.0 { 1.0 } else { (PI * t).sin() / (PI * t) };
        let w = 0.42 - 0.5 * (2.0 * PI * i as f64 / (len - 1) as f64).cos() + 0.08 * (4.0 * PI * i as f64 / (len - 1) as f64).cos();
        h[i % OVER][i / OVER] = sinc * w;
    }
    // Each phase passes DC at unity.
    for p in h.iter_mut() {
        let sum: f64 = p.iter().sum();
        p.iter_mut().for_each(|v| *v /= sum);
    }
    h
}

/// True peak, dBTP: the largest magnitude of the 4× oversampled signal.
pub fn true_peak(channels: &[Vec<f32>]) -> f64 {
    let h = phases();
    let mut peak = 0.0f64;
    for x in channels {
        for (i, &s) in x.iter().enumerate() {
            peak = peak.max(f64::from(s).abs());
            for p in &h {
                // Taps reach TAPS/2 samples either side of position i.
                let mut acc = 0.0;
                for (k, c) in p.iter().enumerate() {
                    let j = i as isize + (TAPS / 2) as isize - k as isize;
                    if let Some(v) = usize::try_from(j).ok().and_then(|j| x.get(j)) {
                        acc += c * f64::from(*v);
                    }
                }
                peak = peak.max(acc.abs());
            }
        }
    }
    if peak > 0.0 { 20.0 * peak.log10() } else { f64::NEG_INFINITY }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    /// A stereo 1 kHz sine at `dbfs` (peak), `seconds` long.
    fn sine(dbfs: f64, seconds: f64) -> Vec<f32> {
        let a = 10f64.powf(dbfs / 20.0);
        (0..(seconds * FS) as usize).map(|i| (a * (2.0 * PI * 1000.0 * i as f64 / FS).sin()) as f32).collect()
    }

    fn stereo(parts: &[(f64, f64)]) -> Vec<Vec<f32>> {
        let ch: Vec<f32> = parts.iter().flat_map(|&(db, s)| sine(db, s)).collect();
        vec![ch.clone(), ch]
    }

    #[test]
    fn k_weighting_matches_the_standards_48k_table() {
        let (s, h) = (shelf(FS), highpass(FS));
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(close(s.b[0], 1.535_124_859_586_97) && close(s.b[1], -2.691_696_189_406_38) && close(s.b[2], 1.198_392_810_852_85));
        assert!(close(s.a[0], -1.690_659_293_182_41) && close(s.a[1], 0.732_480_774_215_85));
        assert!(close(h.a[0], -1.990_047_454_833_98) && close(h.a[1], 0.990_072_250_366_21));
    }

    // EBU Tech 3341 minimum requirements (cases 1–4): each must read −23.0 / −33.0 LUFS ± 0.1.
    #[test]
    fn ebu_3341_stereo_sines_read_their_level() {
        assert!((integrated(&stereo(&[(-23.0, 20.0)]), FS) + 23.0).abs() < 0.1);
        assert!((integrated(&stereo(&[(-33.0, 20.0)]), FS) + 33.0).abs() < 0.1);
    }

    #[test]
    fn ebu_3341_gating_ignores_quiet_passages() {
        let case3 = stereo(&[(-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0)]);
        assert!((integrated(&case3, FS) + 23.0).abs() < 0.1, "relative gate");
        let case4 = stereo(&[(-72.0, 10.0), (-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0), (-72.0, 10.0)]);
        assert!((integrated(&case4, FS) + 23.0).abs() < 0.1, "absolute and relative gates");
    }

    #[test]
    fn silence_has_no_loudness() {
        assert_eq!(integrated(&[vec![0.0; 48_000]], FS), f64::NEG_INFINITY);
        assert_eq!(true_peak(&[vec![0.0; 100]]), f64::NEG_INFINITY);
    }

    #[test]
    fn true_peak_finds_the_peak_between_samples() {
        // fs/4 at a 45° phase: every sample is ±a/√2, the wave peaks at a between them.
        let a = 0.5f64;
        let x: Vec<f32> = (0..4800).map(|i| (a * (PI / 2.0 * i as f64 + PI / 4.0).sin()) as f32).collect();
        let sample_peak = 20.0 * (a / 2f64.sqrt()).log10();
        let tp = true_peak(&[x]);
        assert!((tp - 20.0 * a.log10()).abs() < 0.2, "true peak {tp:.2} dBTP, sample peak {sample_peak:.2} dBFS");
    }
}
