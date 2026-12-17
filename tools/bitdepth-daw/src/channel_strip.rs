//! Native channel EQ and stereo-linked dynamics. Neutral strips have no graph node.
use bitdepth_engine::triple::{triple, ReadEnd, WriteEnd};
use bitdepth_engine::{ProcessContext, Processor};
use serde::{Deserialize, Serialize};
use stave_dsp::effects::{
    dynamics::{Compressor, GainComputer, Topology},
    eq::Band,
};
use stave_dsp::{
    kernel::denormal,
    units::{db, hz, ms},
    Biquad, FilterSpec, Stage,
};
use std::sync::{
    atomic::{AtomicU32, AtomicUsize, Ordering},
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

/// The main-thread end of a running [`Strip`]: a slider move reaches the
/// strip without rebuilding the graph. The strip takes the newest whole
/// `Settings` at its next block (a triple buffer: neither side waits, and
/// the strip never sees settings half written).
pub struct StripControl(WriteEnd<Settings>);

impl StripControl {
    pub fn set(&mut self, s: Settings) {
        *self.0.slot() = s;
        self.0.publish();
    }
}

pub struct Strip {
    settings: ReadEnd<Settings>,
    eq_active: bool,
    comp_active: bool,
    /// The EQ: a bell per band on each side, in series (the sections of a
    /// `MinimumPhase` EQ of the six bands).
    eq: [[Biquad; 6]; 2],
    /// The bands whose bells run. A bell at 0 dB that holds no state is
    /// the identity, but for the flush of a denormal or non-finite sample
    /// at its output, and leaves its state at zero: such a band is not
    /// run. A band runs from the moment it is set off 0 dB, and goes on
    /// running when it comes back (what it holds rings on, and when that
    /// ends cannot be seen from here), until `prepare` clears every state.
    runs: [bool; 6],
    compressor: Compressor,
}

/// Whether `bell` is set to 0 dB.
fn flat(bell: &Biquad) -> bool {
    matches!(bell.spec(), Some(FilterSpec::Peak { gain, .. }) if gain.get() == 0.0)
}
impl Strip {
    /// A strip set to `s`, and the end that sets it while it runs.
    pub fn new(s: Settings) -> (Self, StripControl) {
        let initial_bands: [Band; 6] = std::array::from_fn(|i| Band::Bell {
            frequency: hz(BANDS[i]),
            q: 1.0,
            gain: db(0.0),
        });
        let (write, settings) = triple([s; 3]);
        let mut strip = Self {
            settings,
            eq_active: false,
            comp_active: false,
            eq: [initial_bands.map(|b| Biquad::new(b.spec())); 2],
            runs: [false; 6],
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
        (strip, StripControl(write))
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
            for side in &mut self.eq {
                side[i].set(band.spec());
            }
            self.runs[i] |= !flat(&self.eq[0][i]);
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
        for bell in self.eq.iter_mut().flatten() {
            bell.prepare(rate as f32);
        }
        // Every state is clear: only the bands off 0 dB hold one from here.
        self.runs = std::array::from_fn(|i| !flat(&self.eq[0][i]));
        self.compressor.prepare(rate as f32);
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        if self.settings.refresh() {
            let s = *self.settings.get();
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
                let [left, right] = &mut self.eq;
                for (band, &runs) in self.runs.iter().enumerate() {
                    if runs {
                        l = left[band].tick(l);
                        r = right[band].tick(r);
                    } else {
                        l = denormal::flush(l);
                        r = denormal::flush(r);
                    }
                }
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
    /// The engine is short of time: the tuner's feed waits (it is a
    /// display, not audio).
    paused: bool,
    channels: [usize; 2],
    feed: Arc<PitchFeed>,
    count: usize,
    sum: [f32; 2],
    head: usize,
}
impl PitchTap {
    pub fn new(feed: Arc<PitchFeed>, channels: [usize; 2]) -> Self {
        Self {
            paused: false,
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
    fn degrade(&mut self, level: bitdepth_engine::degrade::Level) {
        self.paused = level >= bitdepth_engine::degrade::Level::Ease;
    }
    fn process(&mut self, cx: &mut ProcessContext) {
        if self.paused {
            return;
        }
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
            // `fetch_update`'s new name, `try_update`, needs Rust 1.95:
            // above the declared rust-version (1.86).
            #[allow(deprecated)]
            let _ = MAIN_REDUCTION.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                (reduction > f32::from_bits(old)).then_some(reduction.to_bits())
            });
        }
    }
}

#[cfg(test)]
mod control_tests {
    use super::*;
    use bitdepth_engine::{InlinePool, Transport};

    /// Where a steady half-scale input settles at the strip's output.
    fn settled(strip: &mut Strip) -> f32 {
        let (input, mut l, mut r) = ([0.5f32; 64], [0.0f32; 64], [0.0f32; 64]);
        for _ in 0..200 {
            let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
            strip.process(&mut ProcessContext {
                inputs: &[&input, &input],
                outputs: &mut outs,
                frames: 64,
                events: &[],
                transport: Transport::default(),
                pool: &InlinePool,
            });
        }
        l[63]
    }

    /// One block of `input` on both sides through `strip`, as bits.
    fn bits(strip: &mut Strip, input: &[f32]) -> Vec<u32> {
        let (mut l, mut r) = (vec![0.0f32; input.len()], vec![0.0f32; input.len()]);
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        strip.process(&mut ProcessContext {
            inputs: &[input, input],
            outputs: &mut outs,
            frames: input.len(),
            events: &[],
            transport: Transport::default(),
            pool: &InlinePool,
        });
        l.iter().chain(&r).map(|x| x.to_bits()).collect()
    }

    /// The strip runs only the bands that may hold state. Against a
    /// `MinimumPhase` EQ of all six bands, every sample of every block is
    /// the same bits: with bands never touched (not run), a band set, the
    /// band taken back to 0 dB while it rings (it must ring out, so it
    /// still runs) and set again, another band joining, and after a
    /// `prepare` that clears the states with one band left off 0 dB.
    /// The input holds a negative zero, a denormal and a value under the
    /// flush floor, which a stateless 0 dB bell turns into zeros.
    #[test]
    fn the_strip_eq_is_all_six_bells_bit_for_bit_whichever_bands_it_runs() {
        use stave_dsp::effects::eq::MinimumPhase;
        const N: usize = 64;
        let eq_bands = |gains: [f32; 6]| -> [Band; 6] {
            std::array::from_fn(|i| Band::Bell {
                frequency: hz(BANDS[i]),
                q: 1.0,
                gain: db(gains[i]),
            })
        };
        let settings = |bands: [f32; 6]| Settings {
            eq: true,
            bands,
            ..Settings::default()
        };
        let input = |block: usize| -> Vec<f32> {
            (0..N)
                .map(|k| match (block * N + k) % 23 {
                    5 => -0.0,
                    11 => 1.0e-39,
                    17 => -3.0e-21,
                    j => ((block * N + k) as f32 * 0.21).sin() * 0.6 + j as f32 * 0.01,
                })
                .collect()
        };
        let first = [0., 4.5, 0., 0., 0., 0.];
        let (mut strip, mut control) = Strip::new(settings(first));
        let mut reference = MinimumPhase::new(&eq_bands(first));
        strip.prepare(48_000., N);
        reference.prepare(48_000.);
        assert_eq!(strip.runs, [false, true, false, false, false, false]);
        let mut block = 0;
        let same = |strip: &mut Strip, reference: &mut MinimumPhase, block: &mut usize| {
            for _ in 0..8 {
                let x = input(*block);
                // Both sides hear the same input, so one reference serves.
                let want: Vec<u32> = x.iter().map(|&v| reference.tick(v).to_bits()).collect();
                let got = bits(strip, &x);
                assert_eq!(got[..N], want[..], "left, block {block}");
                assert_eq!(got[N..], want[..], "right, block {block}");
                *block += 1;
            }
        };
        same(&mut strip, &mut reference, &mut block);
        let steps = [
            // Band 1 back to 0 dB while it rings, band 4 keeping the EQ on.
            (
                [0., 0., 0., 0., -6., 0.],
                [false, true, false, false, true, false],
            ),
            // And set again, with band 0 joining.
            (
                [2., 3., 0., 0., -6., 0.],
                [true, true, false, false, true, false],
            ),
        ];
        for (gains, runs) in steps {
            control.set(settings(gains));
            for (i, band) in eq_bands(gains).into_iter().enumerate() {
                reference.set_band(i, band);
            }
            same(&mut strip, &mut reference, &mut block);
            assert_eq!(strip.runs, runs);
        }
        // A band still ringing at 0 dB is heard: skipping it would not be.
        control.set(settings([0., 0., 0., 0., -6., 0.]));
        for (i, band) in eq_bands([0., 0., 0., 0., -6., 0.]).into_iter().enumerate() {
            reference.set_band(i, band);
        }
        let mut fresh = MinimumPhase::new(&eq_bands([0., 0., 0., 0., -6., 0.]));
        fresh.prepare(48_000.);
        let x = input(block);
        let mut ringing = reference.clone();
        let rung: Vec<u32> = x.iter().map(|&v| ringing.tick(v).to_bits()).collect();
        let unrung: Vec<u32> = x.iter().map(|&v| fresh.tick(v).to_bits()).collect();
        assert_ne!(rung, unrung, "the test's band never rang");
        same(&mut strip, &mut reference, &mut block);
        // `prepare` clears the states: only the band off 0 dB runs again.
        strip.prepare(48_000., N);
        reference.prepare(48_000.);
        assert_eq!(strip.runs, [false, false, false, false, true, false]);
        same(&mut strip, &mut reference, &mut block);
    }

    #[test]
    fn a_running_strip_takes_the_settings_its_control_set_last() {
        let comp = |ratio| Settings {
            comp: true,
            threshold: -40.,
            ratio,
            ..Settings::default()
        };
        let (mut strip, mut control) = Strip::new(comp(1.));
        strip.prepare(48_000., 64);
        assert_eq!(settled(&mut strip), 0.5, "a ratio of 1 passes the signal");
        control.set(comp(2.));
        control.set(comp(20.));
        let squeezed = settled(&mut strip);
        assert!(squeezed < 0.02, "20:1 over a -40 dB threshold: {squeezed}");
        control.set(comp(1.));
        assert_eq!(settled(&mut strip), 0.5);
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
