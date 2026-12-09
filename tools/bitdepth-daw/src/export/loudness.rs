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

/// Both measures, fed a chunk at a time, so a long mix is measured in
/// constant memory (one f64 per 100 ms of audio).
pub struct Meter {
    hop: usize,
    /// K-weighting per channel.
    weight: Vec<(Biquad, Biquad)>,
    /// True-peak interpolator state per channel.
    peaks: Vec<Peak>,
    phases: [[f64; TAPS]; OVER],
    /// Energy of each 100 ms hop so far, summed over channels.
    energy: Vec<f64>,
    frames: usize,
    peak: f64,
}

impl Meter {
    pub fn new(channels: usize, fs: f64) -> Meter {
        Meter {
            hop: ((fs * 0.1).round() as usize).max(1),
            weight: (0..channels).map(|_| (shelf(fs), highpass(fs))).collect(),
            peaks: (0..channels).map(|_| Peak::default()).collect(),
            phases: phases(),
            energy: Vec::new(),
            frames: 0,
            peak: 0.0,
        }
    }

    /// Add the next frames: one slice per channel, equal lengths.
    pub fn add(&mut self, channels: &[&[f32]]) {
        let n = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        self.energy.resize((self.frames + n) / self.hop + 1, 0.0);
        for ((ch, (pre, rlb)), tp) in channels.iter().zip(&mut self.weight).zip(&mut self.peaks) {
            for (i, &x) in ch[..n].iter().enumerate() {
                self.energy[(self.frames + i) / self.hop] +=
                    rlb.tick(pre.tick(f64::from(x))).powi(2);
                tp.push(f64::from(x), &self.phases, &mut self.peak);
            }
        }
        self.frames += n;
    }

    pub fn finish(mut self) -> Loudness {
        for tp in &mut self.peaks {
            tp.flush(&self.phases, &mut self.peak);
        }
        let true_peak = if self.peak > 0.0 {
            20.0 * self.peak.log10()
        } else {
            f64::NEG_INFINITY
        };
        Loudness {
            integrated: self.integrated(),
            true_peak,
        }
    }

    fn integrated(&self) -> f64 {
        let (n, hop) = (self.frames, self.hop);
        if n < hop * 4 {
            return f64::NEG_INFINITY;
        }
        // A partial last hop is left out; a block is four hops.
        let energy = &self.energy[..n / hop];
        let per_block = (hop * 4) as f64;
        let blocks: Vec<f64> = energy
            .windows(4)
            .map(|w| w.iter().sum::<f64>() / per_block)
            .collect();
        let mean = |gate: f64| {
            let kept: Vec<f64> = blocks.iter().copied().filter(|&z| lufs(z) > gate).collect();
            (!kept.is_empty()).then(|| kept.iter().sum::<f64>() / kept.len() as f64)
        };
        let Some(absolute) = mean(-70.0) else {
            return f64::NEG_INFINITY;
        };
        let relative = lufs(absolute) - 10.0;
        mean(relative.max(-70.0)).map_or(f64::NEG_INFINITY, lufs)
    }
}

/// One channel of the true-peak interpolator: the last `TAPS` samples,
/// newest last. Output for sample `i` needs samples up to `i + TAPS/2`,
/// so it trails the input by `TAPS/2`; samples outside the signal are 0.
#[derive(Default)]
struct Peak {
    win: [f64; TAPS],
    pushed: u64,
}

impl Peak {
    fn push(&mut self, x: f64, h: &[[f64; TAPS]; OVER], peak: &mut f64) {
        *peak = peak.max(x.abs());
        self.step(x, h, peak);
    }

    fn step(&mut self, x: f64, h: &[[f64; TAPS]; OVER], peak: &mut f64) {
        self.win.copy_within(1.., 0);
        self.win[TAPS - 1] = x;
        if self.pushed >= (TAPS / 2) as u64 {
            for p in h {
                let acc: f64 = p
                    .iter()
                    .enumerate()
                    .map(|(k, c)| c * self.win[TAPS - 1 - k])
                    .sum();
                *peak = peak.max(acc.abs());
            }
        }
        self.pushed += 1;
    }

    /// The last `TAPS/2` outputs, with silence after the signal.
    fn flush(&mut self, h: &[[f64; TAPS]; OVER], peak: &mut f64) {
        for _ in 0..TAPS / 2 {
            self.step(0.0, h, peak);
        }
    }
}

#[cfg(test)]
impl Loudness {
    /// Measure `channels` (equal lengths) at `sample_rate`.
    pub fn measure(channels: &[Vec<f32>], sample_rate: f64) -> Loudness {
        let mut m = Meter::new(channels.len(), sample_rate);
        m.add(&channels.iter().map(Vec::as_slice).collect::<Vec<_>>());
        m.finish()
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
    let (f0, g, q) = (
        1_681.974_450_955_533,
        3.999_843_853_973_347,
        0.707_175_236_955_419_6,
    );
    let k = (PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    Biquad::new(
        [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    )
}

/// The K-weighting RLB high-pass at `fs`.
fn highpass(fs: f64) -> Biquad {
    let (f0, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
    let k = (PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    Biquad::new(
        [1.0, -2.0, 1.0],
        [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
    )
}

fn lufs(mean_square: f64) -> f64 {
    if mean_square > 0.0 {
        -0.691 + 10.0 * mean_square.log10()
    } else {
        f64::NEG_INFINITY
    }
}

/// Integrated loudness, LUFS.
#[cfg(test)]
pub fn integrated(channels: &[Vec<f32>], fs: f64) -> f64 {
    Loudness::measure(channels, fs).integrated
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
        let sinc = if t == 0.0 {
            1.0
        } else {
            (PI * t).sin() / (PI * t)
        };
        let w = 0.42 - 0.5 * (2.0 * PI * i as f64 / (len - 1) as f64).cos()
            + 0.08 * (4.0 * PI * i as f64 / (len - 1) as f64).cos();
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
#[cfg(test)]
pub fn true_peak(channels: &[Vec<f32>]) -> f64 {
    Loudness::measure(channels, 48_000.0).true_peak
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    /// A stereo 1 kHz sine at `dbfs` (peak), `seconds` long.
    fn sine(dbfs: f64, seconds: f64) -> Vec<f32> {
        let a = 10f64.powf(dbfs / 20.0);
        (0..(seconds * FS) as usize)
            .map(|i| (a * (2.0 * PI * 1000.0 * i as f64 / FS).sin()) as f32)
            .collect()
    }

    fn stereo(parts: &[(f64, f64)]) -> Vec<Vec<f32>> {
        let ch: Vec<f32> = parts.iter().flat_map(|&(db, s)| sine(db, s)).collect();
        vec![ch.clone(), ch]
    }

    #[test]
    fn k_weighting_matches_the_standards_48k_table() {
        let (s, h) = (shelf(FS), highpass(FS));
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(
            close(s.b[0], 1.535_124_859_586_97)
                && close(s.b[1], -2.691_696_189_406_38)
                && close(s.b[2], 1.198_392_810_852_85)
        );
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
        let case4 = stereo(&[
            (-72.0, 10.0),
            (-36.0, 10.0),
            (-23.0, 60.0),
            (-36.0, 10.0),
            (-72.0, 10.0),
        ]);
        assert!(
            (integrated(&case4, FS) + 23.0).abs() < 0.1,
            "absolute and relative gates"
        );
    }

    #[test]
    fn measuring_in_chunks_matches_one_pass() {
        let mix = stereo(&[(-30.0, 3.0), (-12.0, 4.0), (-40.0, 2.0)]);
        let whole = Loudness::measure(&mix, FS);
        let mut m = Meter::new(2, FS);
        let mut at = 0;
        for n in [1, 7, 4_799, 4_800, 63_997].iter().cycle() {
            let end = (at + n).min(mix[0].len());
            m.add(&[&mix[0][at..end], &mix[1][at..end]]);
            at = end;
            if at == mix[0].len() {
                break;
            }
        }
        let chunked = m.finish();
        assert!(
            (chunked.integrated - whole.integrated).abs() < 1e-9,
            "{chunked:?} vs {whole:?}"
        );
        assert_eq!(chunked.true_peak, whole.true_peak);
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
        let x: Vec<f32> = (0..4800)
            .map(|i| (a * (PI / 2.0 * i as f64 + PI / 4.0).sin()) as f32)
            .collect();
        let sample_peak = 20.0 * (a / 2f64.sqrt()).log10();
        let tp = true_peak(&[x]);
        assert!(
            (tp - 20.0 * a.log10()).abs() < 0.2,
            "true peak {tp:.2} dBTP, sample peak {sample_peak:.2} dBFS"
        );
    }

    /// Uniform in [−0.5, 0.5), seeded.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        }
    }

    /// Stereo material at `fs`: noise whose level moves through both
    /// gates, tones from 55 Hz to near Nyquist, a clipped mix, impulses.
    fn material(fs: f64) -> Vec<(String, Vec<Vec<f32>>)> {
        let n = (fs * 12.0) as usize;
        let mut random = Random(fs as u64);
        let level = |i: usize| {
            let t = i as f64 / fs;
            10f64.powf((-50.0 + 44.0 * (0.5 + 0.5 * (t * 0.9).sin())) / 20.0)
        };
        let mut noise = || -> Vec<f32> {
            (0..n)
                .map(|i| (level(i) * 2.0 * random.next()) as f32)
                .collect()
        };
        let mut cases = vec![("noise".to_string(), vec![noise(), noise()])];
        for hz in [55.0, 997.0, 6_300.0, 0.25 * fs, 0.45 * fs] {
            let x: Vec<f32> = (0..n)
                .map(|i| {
                    let t = i as f64 / fs;
                    (0.7 * level(i).sqrt() * (2.0 * PI * hz * t + 0.785).sin()) as f32
                })
                .collect();
            cases.push((format!("{hz} Hz"), vec![x.clone(), x]));
        }
        let clipped: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / fs;
                (3.0 * (2.0 * PI * 220.0 * t).sin() + 0.8 * (2.0 * PI * 3_100.0 * t).sin())
                    .clamp(-0.9, 0.9) as f32
            })
            .collect();
        let reversed: Vec<f32> = clipped.iter().rev().copied().collect();
        cases.push(("clipped".into(), vec![clipped, reversed]));
        let mut impulses = vec![0.0f32; n];
        for k in (0..n).step_by(1_733) {
            impulses[k] = if (k / 1_733) % 2 == 0 { 0.8 } else { -0.6 };
        }
        cases.push(("impulses".into(), vec![impulses.clone(), impulses]));
        cases
    }

    /// The integrated loudness here and `stave_measure`'s are one
    /// measure: the same K-weighting coefficients, hops, blocks and
    /// gates. They differ in the biquad's form (direct form I here,
    /// transposed II there) and in whether a frame's channels are summed
    /// before or after the hop, so in rounding alone: under 1e-9 LU, and
    /// never in the hundredth the API reports.
    #[test]
    fn integrated_loudness_is_stave_measures() {
        use stave_measure::loudness::{LevelMeasure, Lufs};
        let mut cases: Vec<(String, f64, Vec<Vec<f32>>)> = Vec::new();
        for fs in [44_100.0, 48_000.0, 96_000.0] {
            cases.extend(material(fs).into_iter().map(|(name, ch)| (name, fs, ch)));
        }
        let ebu = stereo(&[(-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0)]);
        cases.push(("EBU 3341 case 3".into(), FS, ebu));
        let mix = stereo(&[(-30.0, 3.0), (-12.0, 4.0), (-40.0, 2.0)]);
        cases.push(("three levels".into(), FS, mix));
        cases.push(("silence".into(), FS, vec![vec![0.0; 96_000]; 2]));
        cases.push(("too short".into(), FS, vec![vec![0.5; 9_000]; 2]));
        let reported = |v: f64| v.is_finite().then_some((v * 100.0).round() / 100.0);
        for (name, fs, channels) in &cases {
            let ours = integrated(channels, *fs);
            let planes: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
            let theirs = Lufs::integrated()
                .measure(&planes, *fs)
                .unwrap_or(f64::NEG_INFINITY);
            assert_eq!(reported(ours), reported(theirs), "{name} at {fs} Hz");
            assert!(
                ours == theirs || (ours - theirs).abs() < 1e-9,
                "{name} at {fs} Hz: {ours} here, {theirs} there"
            );
        }
    }
}
