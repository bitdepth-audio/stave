//! Native channel EQ and stereo-linked dynamics. Neutral strips have no graph node.
use bitdepth_engine::{ProcessContext, Processor};
use serde::{Deserialize, Serialize};
use stave_dsp::effects::{
    dynamics::{Compressor, GainComputer, Topology},
    eq::{Band, MinimumPhase},
};
use stave_dsp::{
    units::{db, hz, ms},
    Stage,
};
use std::sync::{
    atomic::{AtomicU32, AtomicUsize, Ordering},
    Arc,
};

pub const BANDS: [f32; 6] = [80., 250., 630., 1600., 4000., 10000.];
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub eq: bool,
    pub bands: [f32; 6],
    pub comp: bool,
    pub threshold: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            eq: false,
            bands: [0.; 6],
            comp: false,
            threshold: -18.,
            ratio: 3.,
            attack_ms: 10.,
            release_ms: 100.,
        }
    }
}
impl Settings {
    pub fn neutral(&self) -> bool {
        *self == Self::default()
    }
    pub fn active(&self) -> bool {
        (self.eq && self.bands.iter().any(|v| *v != 0.)) || (self.comp && self.ratio > 1.)
    }
    pub fn key(&self) -> [u64; 12] {
        let mut key = [0; 12];
        for (i, v) in self.bands.iter().enumerate() {
            key[i] = u64::from(v.to_bits());
        }
        key[6] = u64::from(self.eq);
        key[7] = u64::from(self.comp);
        for (i, v) in [self.threshold, self.ratio, self.attack_ms, self.release_ms]
            .iter()
            .enumerate()
        {
            key[8 + i] = u64::from(v.to_bits());
        }
        key
    }
}
pub struct Strip {
    eq: Option<[MinimumPhase; 2]>,
    compressor: Option<Compressor>,
}
impl Strip {
    pub fn new(s: Settings) -> Self {
        let bands: Vec<_> = BANDS
            .iter()
            .zip(s.bands)
            .filter(|(_, v)| s.eq && *v != 0.)
            .map(|(&f, v)| Band::Bell {
                frequency: hz(f),
                q: 1.0,
                gain: db(v.clamp(-12., 12.)),
            })
            .collect();
        let eq = (!bands.is_empty()).then(|| std::array::from_fn(|_| MinimumPhase::new(&bands)));
        let compressor = (s.comp && s.ratio > 1.).then(|| {
            let mut c = Compressor::new(
                GainComputer {
                    threshold_db: s.threshold.clamp(-60., 0.),
                    ratio: s.ratio.clamp(1., 20.),
                    knee_db: 3.,
                },
                Topology::FeedForward,
            );
            c.set_attack(ms(f64::from(s.attack_ms.clamp(0.5, 100.))));
            c.set_release(ms(f64::from(s.release_ms.clamp(10., 1000.))));
            c
        });
        Self { eq, compressor }
    }
}
impl Processor for Strip {
    fn tail(&self) -> Option<u32> {
        None
    }
    fn prepare(&mut self, rate: f64, _: usize) {
        if let Some(eq) = &mut self.eq {
            for band in eq {
                band.prepare(rate as f32)
            }
        }
        if let Some(c) = &mut self.compressor {
            c.prepare(rate as f32)
        }
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            let mut l = cx.inputs[0][i];
            let mut r = cx.inputs[1][i];
            if let Some(eq) = &mut self.eq {
                l = eq[0].tick(l);
                r = eq[1].tick(r);
            }
            if let Some(c) = &mut self.compressor {
                let gain = c.tick_keyed(1., l.abs().max(r.abs()));
                l *= gain;
                r *= gain;
            }
            cx.outputs[0][i] = l;
            cx.outputs[1][i] = r;
        }
    }
}

// Only the displayed channel gets a tap. The audio thread publishes one 4:1
// decimated stream; note analysis runs on the GUI side, at most ten times/s.
// The window holds at least two periods of the lowest note at 96 kHz
// (2048 samples of the decimated stream: 0.19 s at 44.1 kHz).
const WINDOW: usize = 2048;
/// The lowest note the tuner reads: below a 5-string bass's low B (30.9 Hz)
/// and drop-A (27.5 Hz). The highest: well above a guitar's 24th fret.
const LOWEST_HZ: f64 = 26.;
const HIGHEST_HZ: f64 = 1300.;
pub struct PitchFeed {
    samples: [AtomicU32; WINDOW * 2],
    head: AtomicUsize,
}
impl PitchFeed {
    pub fn new() -> Self {
        Self {
            samples: std::array::from_fn(|_| AtomicU32::new(0)),
            head: AtomicUsize::new(0),
        }
    }
    pub fn read(&self, rate: f64) -> Option<f64> {
        let end = self.head.load(Ordering::Acquire);
        if end < WINDOW {
            return None;
        }
        let block = std::array::from_fn(|i| {
            f32::from_bits(self.samples[(end - WINDOW + i) % (WINDOW * 2)].load(Ordering::Relaxed))
        });
        if self.head.load(Ordering::Acquire).wrapping_sub(end) >= WINDOW {
            return None;
        }
        pitch(&block, rate / 4.)
    }
}
pub struct PitchTap {
    channels: [usize; 2],
    feed: Arc<PitchFeed>,
    count: usize,
    sum: [f32; 2],
    head: usize,
}
impl PitchTap {
    pub fn new(feed: Arc<PitchFeed>, channels: [usize; 2]) -> Self {
        Self {
            head: feed.head.load(Ordering::Acquire),
            channels,
            feed,
            count: 0,
            sum: [0.; 2],
        }
    }
}
impl Processor for PitchTap {
    fn prepare(&mut self, _: f64, _: usize) {}
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        for i in 0..cx.frames {
            for (ch, sum) in self.sum.iter_mut().enumerate() {
                *sum += cx.inputs[self.channels[ch]][i];
            }
            self.count += 1;
            if self.count == 4 {
                let [l, r] = self.sum;
                let mono = if l.abs() >= r.abs() { l } else { r };
                self.feed.samples[self.head % (WINDOW * 2)]
                    .store((0.25 * mono).to_bits(), Ordering::Relaxed);
                self.head = self.head.wrapping_add(1);
                self.count = 0;
                self.sum = [0.; 2];
            }
        }
        self.feed.head.store(self.head, Ordering::Release);
    }
}
fn pitch(x: &[f32; WINDOW], rate: f64) -> Option<f64> {
    let min = (rate / HIGHEST_HZ).floor().max(2.) as usize;
    let max = ((rate / LOWEST_HZ).ceil() as usize).min(WINDOW / 2 - 1);
    let n = WINDOW - max;
    let mean = x.iter().sum::<f32>() / WINDOW as f32;
    let power = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / WINDOW as f32;
    if power < 1e-7 || min + 2 >= max {
        return None;
    }
    let mut diff = [1.; WINDOW / 2];
    let mut total = 0.;
    for lag in 1..=max {
        let mut sum = 0.;
        for i in 0..n {
            let d = x[i] - x[i + lag];
            sum += d * d;
        }
        total += sum;
        diff[lag] = if total > 0. {
            sum * lag as f32 / total
        } else {
            1.
        };
        if lag >= min + 2
            && diff[lag - 1] < 0.12
            && diff[lag - 1] <= diff[lag - 2]
            && diff[lag - 1] < diff[lag]
        {
            let (a, b, c) = (diff[lag - 2], diff[lag - 1], diff[lag]);
            let denom = a - 2. * b + c;
            let offset = if denom > 1e-12 {
                (0.5 * (a - c) / denom).clamp(-0.5, 0.5)
            } else {
                0.
            };
            return Some(rate / ((lag - 1) as f64 + f64::from(offset)));
        }
    }
    None
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Master {
    pub strip: Settings,
    pub pan: f32,
    /// The main bus's safety limiter: on unless the project turned it off
    /// (projects saved before it existed open with it on).
    pub limiter: bool,
    /// Its ceiling, dB true peak.
    pub ceiling_db: f32,
}
impl Default for Master {
    fn default() -> Self {
        Self {
            strip: Settings::default(),
            pan: 0.,
            limiter: true,
            ceiling_db: CEILING_DB,
        }
    }
}
impl Master {
    pub fn neutral(&self) -> bool {
        *self == Self::default()
    }
}

/// The main limiter's default ceiling, dBTP.
pub const CEILING_DB: f32 = -1.0;
/// The ceilings the main limiter accepts, dBTP.
pub const CEILING_RANGE: std::ops::RangeInclusive<f32> = -12.0..=0.0;

/// The live main limiter's deepest gain reduction since the meter last
/// read it, dB (≥ 0) as f32 bits. Offline renders do not write it.
pub static MAIN_REDUCTION: AtomicU32 = AtomicU32::new(0);

/// Take the main limiter's deepest reduction since the last call, dB (≥ 0).
pub fn take_main_reduction() -> f32 {
    f32::from_bits(MAIN_REDUCTION.swap(0, Ordering::Relaxed))
}

/// The main bus's true-peak brickwall limiter, stereo-linked: each side
/// runs its own look-ahead limiter and both take the smaller gain, so the
/// image holds and neither side can pass the ceiling (each side's own gain
/// already keeps it under; the shared one is never larger). Lookahead is
/// the true-peak minimum (64-sample ramp): ~2.2 ms latency at 44.1 kHz,
/// which the graph's delay compensation counts like any plugin's.
pub struct MainLimiter {
    sides: [stave_dsp::effects::dynamics::Limiter; 2],
    publish: bool,
}
impl MainLimiter {
    /// `publish`: report gain reduction to [`MAIN_REDUCTION`] (the live graph).
    pub fn new(ceiling_db: f32, publish: bool) -> Self {
        use stave_dsp::effects::dynamics::{Limiter, Peaks};
        let ceiling = ceiling_db.clamp(*CEILING_RANGE.start(), *CEILING_RANGE.end());
        let side = || {
            let mut l = Limiter::new(Peaks::True, db(ceiling));
            l.set_lookahead(ms(1.0));
            l.set_release(ms(100.0));
            l
        };
        Self {
            sides: [side(), side()],
            publish,
        }
    }
}
impl Processor for MainLimiter {
    fn prepare(&mut self, rate: f64, _: usize) {
        for s in &mut self.sides {
            s.prepare(rate as f32);
        }
    }
    fn latency(&self) -> u32 {
        self.sides[0].latency()
    }
    fn tail(&self) -> Option<u32> {
        Some(self.sides[0].latency())
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        let mut least = 1.0f32;
        for i in 0..cx.frames {
            let [a, b] = &mut self.sides;
            let l = a.tick(cx.inputs[0][i]);
            let r = b.tick(cx.inputs[1][i]);
            let (ga, gb) = (a.gain(), b.gain());
            let g = ga.min(gb);
            least = least.min(g);
            cx.outputs[0][i] = if ga > 0. { l * (g / ga).min(1.) } else { 0. };
            cx.outputs[1][i] = if gb > 0. { r * (g / gb).min(1.) } else { 0. };
        }
        if self.publish && least < 1.0 {
            let reduction = -20. * least.max(1e-6).log10();
            let _ = MAIN_REDUCTION.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                (reduction > f32::from_bits(old)).then_some(reduction.to_bits())
            });
        }
    }
}

#[cfg(test)]
mod bass_tests {
    use super::*;

    /// A plucked bass note: the fundamental with strong 2nd and 3rd harmonics, decaying.
    fn bass(hz: f64, rate: f64) -> [f32; WINDOW] {
        std::array::from_fn(|i| {
            let t = i as f64 / rate;
            let w = std::f64::consts::TAU * hz * t;
            (0.3 * (w.sin() + 0.8 * (2. * w).sin() + 0.5 * (3. * w).sin()) * (-t * 1.5).exp())
                as f32
        })
    }

    #[test]
    fn the_tuner_reads_bass_low_strings() {
        // The analysis runs on the 4:1 decimated stream.
        for session in [44_100., 48_000., 96_000.] {
            let rate = session / 4.;
            for hz in [27.5, 30.87, 41.2, 55., 73.42, 98.] {
                let got = pitch(&bass(hz, rate), rate).unwrap_or(0.);
                let cents = 1200. * (got / hz).log2();
                assert!(
                    cents.abs() < 5.,
                    "{hz} Hz at {session}: read {got:.2} Hz ({cents:+.1} cents)"
                );
            }
        }
    }
}
