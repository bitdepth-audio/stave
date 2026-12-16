//! The library as one list (DSP.md R6): every catalogued stage — the
//! stave-host catalog and its reference models, the circuits (each
//! hand topology, each deck and classic topology on `Circuit<Dk>`),
//! learned, physical, effects and the primitives they
//! are built from — at a setting it is documented at, with the drive it
//! works at and how its rate invariance is read.
//!
//! An entry builds a fresh, unprepared stage each call, so one rate's
//! state never leaks into another's.

mod circuits;
mod effects;
mod learned;
mod physical;
mod primitives;

use stave_dsp::learned::RateMismatch;
use stave_dsp::Stage;
use stave_host::stages::{CATALOG, REFERENCES};

/// How an entry's rate invariance is read.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Measure {
    /// A time-invariant stage, linear or not: its small-signal gain at
    /// 100 Hz, 1 kHz and 5 kHz together, and the stronger of its second
    /// and third harmonics under a hot 200 Hz sine.
    Response,
    /// A time-varying stage (modulation, a pitch shift, a detector's
    /// envelope): its output level for a multisine over a second,
    /// against the multisine's.
    Level,
    /// A resonant or reverberant stage (a reverb, a comb, a modal bank):
    /// the energy it puts out over a second for a short Gaussian pulse,
    /// against the pulse's — the response's power averaged over the
    /// pulse's band, which a few discrete tones on sharp peaks are not.
    Energy,
    /// Output that ignores the input: its level and its zero-crossing
    /// rate (its pitch, where it crosses 20 times a second or more).
    Generator,
    /// A random process: its level over a second. One realisation a
    /// rate, so the spread is the estimate's own variance as much as the
    /// process's; its crossings are not read (a rough path's count grows
    /// with the rate).
    Random,
}

/// A rate a stage declines, by its documented policy.
pub type Refuses = fn(f32) -> bool;

/// A stage built for a run, and its rate guard's account when it has
/// one (a learned model's).
pub trait Subject {
    fn stage(&mut self) -> &mut dyn Stage;
    /// The mismatch between the rate it was trained (or fitted) at and
    /// the one it was prepared at, as the model reports it — whether it
    /// then refuses (silence) or serves the rate is its policy's call.
    fn refusal(&self) -> Option<RateMismatch>;
}

struct Plain<S>(S);

impl<S: Stage> Subject for Plain<S> {
    fn stage(&mut self) -> &mut dyn Stage {
        &mut self.0
    }
    fn refusal(&self) -> Option<RateMismatch> {
        None
    }
}

struct Guarded<S>(S, fn(&S) -> Option<RateMismatch>);

impl<S: Stage> Subject for Guarded<S> {
    fn stage(&mut self) -> &mut dyn Stage {
        &mut self.0
    }
    fn refusal(&self) -> Option<RateMismatch> {
        (self.1)(&self.0)
    }
}

/// One catalogued stage.
pub struct Entry {
    pub family: &'static str,
    pub name: String,
    pub build: Box<dyn Fn() -> Box<dyn Subject> + Send + Sync>,
    pub measure: Measure,
    /// Its input at rest (a circuit's bias, volts), its small-signal
    /// amplitude and its hot amplitude, in its input's units.
    pub bias: f32,
    pub small: f32,
    pub hot: f32,
    /// No sample beyond this, for any input the robustness sweep gives.
    pub bound: f32,
    /// Rates its policy refuses (silence and a reported mismatch), by
    /// design; `never` for most.
    pub refuses: Refuses,
    /// Its invariance is read at T1 only: a netlist that costs tens of
    /// microseconds a sample unoptimised, or the same netlist as an entry
    /// T0 reads (a reference model beside its topology). T0 still sweeps
    /// its rates.
    pub heavy: bool,
}

pub fn never(_: f32) -> bool {
    false
}

fn plain<S: Stage + 'static>(s: S) -> Box<dyn Subject> {
    Box::new(Plain(s))
}

impl Entry {
    fn new(
        family: &'static str,
        name: impl Into<String>,
        measure: Measure,
        build: impl Fn() -> Box<dyn Subject> + Send + Sync + 'static,
    ) -> Self {
        Self {
            family,
            name: name.into(),
            build: Box::new(build),
            measure,
            bias: 0.0,
            small: 0.01,
            hot: 1.0,
            bound: 100.0,
            refuses: never,
            heavy: false,
        }
    }

    fn heavy(mut self) -> Self {
        self.heavy = true;
        self
    }

    fn drive(mut self, bias: f32, small: f32, hot: f32) -> Self {
        (self.bias, self.small, self.hot) = (bias, small, hot);
        self
    }

    fn bound(mut self, bound: f32) -> Self {
        self.bound = bound;
        self
    }

    fn refuses(mut self, refuses: Refuses) -> Self {
        self.refuses = refuses;
        self
    }
}

/// `stage` measured as `measure`.
fn stage<S: Stage + 'static>(
    family: &'static str,
    name: &str,
    measure: Measure,
    build: impl Fn() -> S + Send + Sync + 'static,
) -> Entry {
    Entry::new(family, name, measure, move || plain(build()))
}

/// A network and its own account of a rate it was not trained at.
fn guarded<S: Stage + 'static>(s: S, mismatch: fn(&S) -> Option<RateMismatch>) -> Box<dyn Subject> {
    Box::new(Guarded(s, mismatch))
}

/// The circuits' and the catalog's own stages.
fn catalog(out: &mut Vec<Entry>) {
    for spec in CATALOG {
        let e = Entry::new("catalog", spec.name, Measure::Response, move || {
            plain((spec.build)(&(spec.params)()))
        });
        out.push(match spec.name {
            "circuit/common_cathode" => e.bound(1e3),
            _ => e,
        });
    }
    for spec in REFERENCES {
        let e = Entry::new("references", spec.name, Measure::Response, move || {
            plain((spec.build)(&(spec.params)()))
        })
        .heavy();
        out.push(match spec.name {
            // Its full scale is 0.1 V in: the ladder's own small signal.
            "circuit/moog_904a" => e.drive(0.0, 0.01, 1.0),
            _ => e.bound(1e3),
        });
    }
}

/// Every entry, family by family.
pub fn library() -> Vec<Entry> {
    let mut out = Vec::new();
    catalog(&mut out);
    circuits::circuits(&mut out);
    learned::learned(&mut out);
    physical::physical(&mut out);
    effects::effects(&mut out);
    primitives::primitives(&mut out);
    out
}
