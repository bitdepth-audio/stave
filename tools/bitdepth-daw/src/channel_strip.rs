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
    atomic::{fence, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    Arc,
};

/// Target for channel strip & tuner operations: a track ID or Main.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ChannelTarget {
    Track(u32),
    Main,
}

impl ChannelTarget {
    pub const fn track_id(self) -> Option<u32> {
        match self {
            Self::Track(id) => Some(id),
            Self::Main => None,
        }
    }
}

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
}

/// Wait-free seqlock so slider moves update a live `Strip` without rebuilding the graph or tearing.
pub struct StripControl {
    version: AtomicU64,
    eq_comp: AtomicU32,
    bands: [AtomicU32; 6],
    threshold: AtomicU32,
    ratio: AtomicU32,
    attack_ms: AtomicU32,
    release_ms: AtomicU32,
}

impl StripControl {
    pub fn new(s: Settings) -> Self {
        let c = Self {
            // Even version = settled; odd = writer in progress.
            version: AtomicU64::new(2),
            eq_comp: AtomicU32::new(0),
            bands: std::array::from_fn(|_| AtomicU32::new(0)),
            threshold: AtomicU32::new(0),
            ratio: AtomicU32::new(0),
            attack_ms: AtomicU32::new(0),
            release_ms: AtomicU32::new(0),
        };
        c.write_fields(s);
        c
    }

    fn write_fields(&self, s: Settings) {
        let flags = u32::from(s.eq) | (u32::from(s.comp) << 1);
        self.eq_comp.store(flags, Ordering::Relaxed);
        for (a, b) in self.bands.iter().zip(s.bands) {
            a.store(b.to_bits(), Ordering::Relaxed);
        }
        self.threshold
            .store(s.threshold.to_bits(), Ordering::Relaxed);
        self.ratio.store(s.ratio.to_bits(), Ordering::Relaxed);
        self.attack_ms
            .store(s.attack_ms.to_bits(), Ordering::Relaxed);
        self.release_ms
            .store(s.release_ms.to_bits(), Ordering::Relaxed);
    }

    pub fn set(&self, s: Settings) {
        self.version.fetch_add(1, Ordering::Release);
        self.write_fields(s);
        self.version.fetch_add(1, Ordering::Release);
    }

    /// Wait-free snapshot read on the RT thread; returns `None` if unchanged or a write is mid-flight.
    fn try_read(&self, last_ver: u64) -> Option<(u64, Settings)> {
        let v1 = self.version.load(Ordering::Acquire);
        if v1 == last_ver || (v1 & 1) != 0 {
            return None;
        }
        let flags = self.eq_comp.load(Ordering::Relaxed);
        let s = Settings {
            eq: (flags & 1) != 0,
            comp: (flags & 2) != 0,
            bands: std::array::from_fn(|i| f32::from_bits(self.bands[i].load(Ordering::Relaxed))),
            threshold: f32::from_bits(self.threshold.load(Ordering::Relaxed)),
            ratio: f32::from_bits(self.ratio.load(Ordering::Relaxed)),
            attack_ms: f32::from_bits(self.attack_ms.load(Ordering::Relaxed)),
            release_ms: f32::from_bits(self.release_ms.load(Ordering::Relaxed)),
        };
        fence(Ordering::Acquire);
        if self.version.load(Ordering::Relaxed) != v1 {
            return None;
        }
        Some((v1, s))
    }

    fn read_blocking_non_rt(&self) -> (u64, Settings) {
        loop {
            if let Some(got) = self.try_read(0) {
                return got;
            }
            std::hint::spin_loop();
        }
    }
}

pub struct Strip {
    control: Arc<StripControl>,
    version: u64,
    eq_active: bool,
    comp_active: bool,
    eq: [MinimumPhase; 2],
    compressor: Compressor,
}
impl Strip {
    pub fn new(s: Settings) -> Self {
        Self::with_control(Arc::new(StripControl::new(s)))
    }

    pub fn with_control(control: Arc<StripControl>) -> Self {
        let initial_bands: [Band; 6] = std::array::from_fn(|i| Band::Bell {
            frequency: hz(BANDS[i]),
            q: 1.0,
            gain: db(0.0),
        });
        let (version, s) = control.read_blocking_non_rt();
        let mut strip = Self {
            control,
            version,
            eq_active: false,
            comp_active: false,
            eq: std::array::from_fn(|_| MinimumPhase::new(&initial_bands)),
            compressor: Compressor::new(
                GainComputer {
                    threshold_db: -18.,
                    ratio: 3.,
                    knee_db: 3.,
                },
                Topology::FeedForward,
            ),
        };
        strip.configure(s);
        strip
    }

    /// Update EQ & compressor in place with zero heap allocation.
    fn configure(&mut self, s: Settings) {
        self.eq_active = s.eq && s.bands.iter().any(|v| *v != 0.);
        for (i, (&freq, &gain_db)) in BANDS.iter().zip(&s.bands).enumerate() {
            let gain = if s.eq { gain_db.clamp(-12., 12.) } else { 0. };
            let band = Band::Bell {
                frequency: hz(freq),
                q: 1.0,
                gain: db(gain),
            };
            self.eq[0].set_band(i, band);
            self.eq[1].set_band(i, band);
        }
        self.comp_active = s.comp && s.ratio > 1.;
        if self.comp_active {
            self.compressor.set_computer(GainComputer {
                threshold_db: s.threshold.clamp(-60., 0.),
                ratio: s.ratio.clamp(1., 20.),
                knee_db: 3.,
            });
            self.compressor
                .set_attack(ms(f64::from(s.attack_ms.clamp(0.5, 100.))));
            self.compressor
                .set_release(ms(f64::from(s.release_ms.clamp(10., 1000.))));
        } else {
            self.compressor.reset();
        }
    }
}
impl Processor for Strip {
    fn tail(&self) -> Option<u32> {
        None
    }
    fn prepare(&mut self, rate: f64, _: usize) {
        for band in &mut self.eq {
            band.prepare(rate as f32);
        }
        self.compressor.prepare(rate as f32);
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        if let Some((ver, s)) = self.control.try_read(self.version) {
            self.version = ver;
            self.configure(s);
        }
        if !self.eq_active && !self.comp_active {
            for c in 0..cx.outputs.len().min(cx.inputs.len()) {
                cx.outputs[c][..cx.frames].copy_from_slice(&cx.inputs[c][..cx.frames]);
            }
            return;
        }
        for i in 0..cx.frames {
            let mut l = cx.inputs[0][i];
            let mut r = cx.inputs[1][i];
            if self.eq_active {
                l = self.eq[0].tick(l);
                r = self.eq[1].tick(r);
            }
            if self.comp_active {
                let gain = self.compressor.tick_keyed(1., l.abs().max(r.abs()));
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
impl Default for PitchFeed {
    fn default() -> Self {
        Self::new()
    }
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
