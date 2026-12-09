//! Loudness and true peak, per ITU-R BS.1770-4 (EBU R128's measures):
//! integrated loudness in LUFS (`stave_measure`'s meter: K-weighting,
//! 400 ms blocks overlapping by 75 %, an absolute gate at −70 LUFS and a
//! relative gate 10 LU below the absolutely-gated level) and true peak in
//! dBTP (4× oversampled, Annex 2). Every channel weighs 1, as for left
//! and right.

use std::f64::consts::PI;

use stave_measure::loudness::{LevelMeasure, LevelMeter, Lufs, LufsWindow, Outside, StreamSpec};

/// A measured mix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loudness {
    /// Integrated loudness, LUFS (−∞ for silence).
    pub integrated: f64,
    /// True peak, dBTP (−∞ for silence).
    pub true_peak: f64,
}

/// Both measures, fed a chunk at a time, so a long mix is measured in
/// constant memory (two f64s per 100 ms of audio).
pub struct Meter {
    integrated: Box<dyn LevelMeter>,
    /// True-peak interpolator state per channel.
    peaks: Vec<Peak>,
    phases: [[f64; TAPS]; OVER],
    peak: f64,
}

impl Meter {
    pub fn new(channels: usize, fs: f64) -> Meter {
        Meter {
            integrated: Lufs {
                window: LufsWindow::Integrated,
                channel_weights: Some(vec![1.0; channels]),
            }
            .meter(&StreamSpec {
                channels,
                sample_rate: fs,
                outside: Outside::Silence,
            }),
            peaks: (0..channels).map(|_| Peak::default()).collect(),
            phases: phases(),
            peak: 0.0,
        }
    }

    /// Add the next frames: one slice per channel, equal lengths.
    pub fn add(&mut self, channels: &[&[f32]]) {
        let n = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        self.integrated.push(channels);
        for (ch, tp) in channels.iter().zip(&mut self.peaks) {
            for &x in &ch[..n] {
                tp.push(f64::from(x), &self.phases, &mut self.peak);
            }
        }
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
            integrated: self.integrated.level().unwrap_or(f64::NEG_INFINITY),
            true_peak,
        }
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
}
