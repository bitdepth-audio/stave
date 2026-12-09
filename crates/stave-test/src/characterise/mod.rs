//! A characterisation matrix per circuit (DSP.md R17 and its
//! "Measurement design"): one builder call holds a model to its
//! reference on every characteristic at once — operating point,
//! small-signal response in magnitude and phase, the best linear
//! approximation against level, compression, each harmonic H2–H15 in
//! magnitude and phase, THD+N, intermodulation, dynamics after a burst
//! and aliasing — each with its own budget, oversampled and at the
//! shipping rates.
//!
//! The pieces:
//!
//! - a **plan** ([`plan`], `spice/<name>.plan`): the runs, built from
//!   stave-measure's [`suite`](stave_measure::suite) at levels relative
//!   to the circuit's knee;
//! - a **reference** ([`table`]): ngspice's simulation of the same plan
//!   on the same deck (`spice/<name>.table`, by
//!   `scripts/ngspice-simulate.py`), or a pinned fingerprint, a measured
//!   target or a capture — one table format for all;
//! - a **model** ([`model`]): `Circuit<Dk>` on the deck, or a hand
//!   topology's ticking stage, run through the plan into a table;
//! - the **comparison** ([`compare`]), check by check;
//! - any hosted plugin as a **black box** ([`black_box`]): a VST3, an
//!   Audio Unit or a catalog stage through the same plan, set side by
//!   side with another (a benchmark, never a reference).
//!
//! Tiers: [`Tier::T0`] (every commit: C1, C2, C3 and C5 at three levels
//! at 1 kHz, C10 at 48 kHz, well under a second) and [`Tier::T1`] (the
//! references job: the whole grid, at 44.1, 48 and 96 kHz too).
//!
//! ```
//! use stave_test::characterise::{Budget, Characterise, Check};
//!
//! // Circuit<Dk> on spice/diode_clipper.cir, held to ngspice's run of
//! // spice/diode_clipper.plan: the T0 matrix, oversampled 8× and at 48 kHz.
//! Characterise::ngspice("diode_clipper")
//!     .circuit()
//!     .oversampled(8)
//!     .budget(Check::OperatingPoint, Budget::volts(1e-9))
//!     // The deck keeps the 1N4148's 4 pF junction, which DK leaves out (R11).
//!     .budget(Check::Response, Budget::db(0.01).degrees(0.05))
//!     .budget(Check::Harmonics, Budget::db(0.5).degrees(5.0))
//!     .shipping(Check::Aliasing, Budget::dbc(-20.0))
//!     .run()
//!     .assert();
//! ```

pub mod audibility;
pub mod black_box;
pub mod compare;
pub mod fingerprint;
pub mod kernels;
pub mod model;
pub mod plan;
pub mod table;

use std::fmt;

use stave_dsp::circuit::devices::{pentode, triode};
use stave_dsp::circuit::netlist::{ElementKind, Netlist};
use stave_measure::suite::period::SHIPPING_RATES;

pub use audibility::Audibility;
pub use compare::{Check, Measurement};
pub use fingerprint::Fingerprint;
pub use model::Model;
pub use plan::{Input, Plan, Tier};
pub use table::{Table, Target};

use table::fixtures;

/// The rates a check is judged at.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rates {
    /// The solver's rate: 48 kHz times the case's oversampling.
    Oversampled,
    /// The host rates a plugin ships at (T0: 48 kHz; T1: 44.1, 48 and
    /// 96 kHz), in the case's [`Shipping`] configuration: its
    /// oversampling (the model run at that multiple of the host rate,
    /// the decimator taken as ideal: its own passband and stopband are
    /// `oversampler_conformance.rs`'s), its prewarp and its
    /// antiderivative anti-aliasing (R12).
    Shipping,
}

/// How a case ships (DSP.md R12): the oversampling it runs at inside the
/// host rate, the frequency its reactances are prewarped to, and whether
/// its solve runs first-order stateful ADAA (A1).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Shipping {
    pub oversample: u32,
    pub prewarp: Option<f64>,
    pub adaa: bool,
}

impl Shipping {
    /// At the host rate, the plain trapezoidal rule.
    pub const PLAIN: Self = Self {
        oversample: 1,
        prewarp: None,
        adaa: false,
    };

    /// `oversample`× the host rate, unwarped.
    pub const fn oversampled(oversample: u32) -> Self {
        Self {
            oversample,
            prewarp: None,
            adaa: false,
        }
    }

    pub const fn prewarped(self, hz: f64) -> Self {
        Self {
            prewarp: Some(hz),
            ..self
        }
    }

    /// With first-order stateful ADAA in the solve (DSP.md A1).
    pub const fn antialiased(self) -> Self {
        Self { adaa: true, ..self }
    }

    /// The latency this configuration adds at the host rate `host`, in
    /// seconds, that the plugin reports with its oversampler's: ADAA's
    /// half an inner sample (its kernel `½(1 + z⁻¹)` is that delay times
    /// `cos(ωT/2)`), none otherwise. The characterisation reads a shipped
    /// model's phases with it taken out, as the host's delay
    /// compensation would (R12); R16's null aligns it anyway.
    pub fn latency_seconds(self, host: f64) -> f64 {
        if self.adaa {
            0.5 / (host * f64::from(self.oversample))
        } else {
            0.0
        }
    }
}

impl fmt::Display for Shipping {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}×", self.oversample)?;
        if let Some(hz) = self.prewarp {
            write!(f, ", prewarped to {:.3} kHz", hz / 1e3)?;
        }
        if self.adaa {
            write!(f, ", ADAA")?;
        }
        Ok(())
    }
}

/// A check's budget: its first error (dB, volts, or a dBc ceiling for
/// aliasing) and, where it has one, its second (degrees; dB for
/// dynamics).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Budget {
    pub first: f64,
    pub second: Option<f64>,
}

impl Budget {
    pub fn db(db: f64) -> Self {
        Self {
            first: db,
            second: None,
        }
    }

    pub fn volts(volts: f64) -> Self {
        Self::db(volts)
    }

    /// A ceiling on the model's own level, re the fundamental.
    pub fn dbc(dbc: f64) -> Self {
        Self::db(dbc)
    }

    pub fn degrees(self, degrees: f64) -> Self {
        Self {
            second: Some(degrees),
            ..self
        }
    }

    /// The second error of [`Check::Dynamics`]: the probe's level, in dB.
    pub fn probe_db(self, db: f64) -> Self {
        self.degrees(db)
    }
}

/// A characterisation: a circuit's plan held to a target on a model.
pub struct Characterise {
    name: String,
    target: Target,
    plan: Plan,
    deck: Netlist,
    tier: Tier,
    oversample: u32,
    shipping: Shipping,
    budgets: Vec<(Check, Rates, Budget)>,
    model: Option<Model>,
    deck_name: String,
    catalogue: Option<String>,
    kernels: Option<kernels::KernelPlan>,
}

impl Characterise {
    /// `spice/<name>.cir` through `spice/<name>.plan`, against ngspice's
    /// `spice/<name>.table`.
    pub fn ngspice(name: &str) -> Self {
        let plan_path = fixtures().join(format!("spice/{name}.plan"));
        let text = std::fs::read_to_string(&plan_path).unwrap_or_else(|e| {
            panic!(
                "{}: {e} (write it with STAVE_BLESS=1 cargo test -p stave-test --test it characterise::)",
                plan_path.display()
            )
        });
        let plan = Plan::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", plan_path.display()));
        Self {
            name: name.to_string(),
            target: Target::ngspice(name),
            plan,
            deck: deck(name),
            tier: Tier::T0,
            oversample: 8,
            shipping: Shipping::PLAIN,
            budgets: Vec::new(),
            model: None,
            deck_name: name.to_string(),
            catalogue: None,
            kernels: None,
        }
    }

    /// The catalogued model this case pins (its `stave_dsp` path), for
    /// the fingerprint and the model catalogue's plots.
    pub fn catalogue(self, path: &str) -> Self {
        Self {
            catalogue: Some(path.into()),
            ..self
        }
    }

    /// Measure the model's nonlinear kernels too (C12, DSP.md M6): the
    /// plan's sweeps at levels re the knee, kept in the fingerprint and
    /// drawn on the model catalogue ([`kernels`]).
    pub fn kernels(self, plan: kernels::KernelPlan) -> Self {
        Self {
            kernels: Some(plan),
            ..self
        }
    }

    /// Hold the model to another reference in the table format: a pinned
    /// fingerprint, a measured target, a capture.
    pub fn against(self, target: Target) -> Self {
        Self { target, ..self }
    }

    /// Rename the case (several models on one plan).
    pub fn named(self, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..self
        }
    }

    pub fn tier(self, tier: Tier) -> Self {
        Self { tier, ..self }
    }

    /// The solver's rate: `oversample` × 48 kHz (8 unless set).
    pub fn oversampled(self, oversample: u32) -> Self {
        Self { oversample, ..self }
    }

    /// The shipping configuration ([`Shipping::PLAIN`] unless set): the
    /// [`Rates::Shipping`] runs are at the host rates times its
    /// oversampling, a circuit prewarped and anti-aliased as it says.
    pub fn shipped(self, shipping: Shipping) -> Self {
        Self { shipping, ..self }
    }

    /// The budget for `check` at the oversampled rate.
    pub fn budget(mut self, check: Check, budget: Budget) -> Self {
        self.budgets.push((check, Rates::Oversampled, budget));
        self
    }

    /// The budget for `check` at the shipping rates.
    pub fn shipping(mut self, check: Check, budget: Budget) -> Self {
        self.budgets.push((check, Rates::Shipping, budget));
        self
    }

    /// `Circuit<Dk>` on the deck.
    pub fn circuit(self) -> Self {
        let netlist = self.deck.clone();
        self.netlist(netlist)
    }

    /// `Circuit<Dk>` on a netlist built from the deck (stave's devices in
    /// place of its behavioural ones).
    pub fn netlist(self, netlist: Netlist) -> Self {
        Self {
            model: Some(Model::Circuit(netlist)),
            ..self
        }
    }

    /// A hand topology: `make(rate)` returns a ticker that takes the
    /// stimulus at `i / rate` and returns the output then.
    pub fn stage<T: FnMut(f64) -> f64 + 'static>(self, make: impl Fn(f64) -> T + 'static) -> Self {
        Self {
            model: Some(Model::Stage {
                make: Box::new(move |rate| Box::new(make(rate))),
                operating_point: Vec::new(),
            }),
            ..self
        }
    }

    /// A node voltage the hand topology reports at rest (C1).
    pub fn operating_point(mut self, node: &str, volts: f64) -> Self {
        if let Some(Model::Stage {
            operating_point, ..
        }) = &mut self.model
        {
            operating_point.push((node.to_ascii_lowercase(), volts));
        }
        self
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Run the model through the plan at every rate and compare.
    pub fn run(self) -> Characterisation {
        let reference = match self.target.load() {
            Ok(t) => t,
            Err(skip) => {
                return Characterisation {
                    name: self.name,
                    against: String::new(),
                    tier: self.tier,
                    rows: Vec::new(),
                    tables: Vec::new(),
                    skipped: Some(skip),
                    capped: 0,
                    seconds: 0.0,
                    plan: self.plan,
                    reference: None,
                    model: String::new(),
                    catalogue: self.catalogue,
                    kernels: None,
                }
            }
        };
        let model = self
            .model
            .as_ref()
            .expect("no model: call .circuit(), .netlist() or .stage()");
        let nodes: Vec<String> = reference.op.iter().map(|(n, _)| n.clone()).collect();
        let shipping: &[f64] = match self.tier {
            Tier::T0 => &[48_000.0],
            Tier::T1 => &SHIPPING_RATES,
        };
        let mut rates = vec![(48_000.0 * f64::from(self.oversample), Rates::Oversampled)];
        let m = f64::from(self.shipping.oversample.max(1));
        rates.extend(shipping.iter().map(|&r| (r * m, Rates::Shipping)));
        let mut rows = Vec::new();
        let mut tables = Vec::new();
        // Each table's configuration, so a cached table is the same model's.
        let mut warps: Vec<Shipping> = Vec::new();
        let mut capped = 0;
        let started = std::time::Instant::now();
        for (rate, class) in rates {
            // A memoryless circuit runs "oversampled" at a shipping rate:
            // measure once.
            let config = match class {
                Rates::Oversampled => Shipping::PLAIN,
                Rates::Shipping => self.shipping,
            };
            let cached = tables
                .iter()
                .zip(&warps)
                .find(|((r, _), w): &(&(f64, Table), &Shipping)| *r == rate && **w == config)
                .map(|((_, t), _)| t.clone());
            let table = match cached {
                Some(t) => t,
                None => {
                    let (t, health) = model.measure(
                        &self.plan,
                        &self.deck,
                        self.tier,
                        rate,
                        class == Rates::Oversampled,
                        config,
                        &nodes,
                    );
                    capped += health.capped;
                    t
                }
            };
            for check in Check::ALL {
                let Some(m) = compare::compare(check, &self.plan, self.tier, &reference, &table)
                else {
                    continue;
                };
                let budget = self
                    .budgets
                    .iter()
                    .find(|(c, r, _)| *c == check && *r == class)
                    .map(|b| b.2);
                rows.push(Row {
                    check,
                    rate,
                    class,
                    measurement: m,
                    budget,
                });
            }
            if !tables
                .iter()
                .zip(&warps)
                .any(|((r, _), w)| *r == rate && *w == config)
            {
                tables.push((rate, table));
                warps.push(config);
            }
        }
        let kernels = self.kernels.as_ref().map(|k| {
            kernels::measure(model, &self.plan, k).unwrap_or_else(|| {
                panic!(
                    "{}: no kernels (no knee, or the sweep did not separate)",
                    self.name
                )
            })
        });
        let what = match model {
            Model::Circuit(_) => "Circuit<Dk>",
            Model::Stage { .. } => "a hand topology",
            Model::Delayed { .. } => "a black box",
        };
        Characterisation {
            name: self.name,
            against: format!(
                "{} ({}); shipping {}",
                reference.source,
                self.target.regenerate(),
                self.shipping
            ),
            tier: self.tier,
            rows,
            tables,
            skipped: None,
            capped,
            seconds: started.elapsed().as_secs_f64(),
            model: match (model, &self.catalogue) {
                // A catalogued netlist (a classic's topology) on the deck's plan.
                (Model::Circuit(_), Some(path)) => format!(
                    "{what} on {}, through spice/{}.plan",
                    path.trim_start_matches("stave_dsp::circuit::"),
                    self.deck_name
                ),
                _ => format!("{what} on spice/{}.cir", self.deck_name),
            },
            reference: Some((
                format!("{} ({})", reference.source, self.target.regenerate()),
                reference,
            )),
            plan: self.plan,
            catalogue: self.catalogue,
            kernels,
        }
    }
}

/// The sample library for C13 (DSP.md R22), or why a test that needs it
/// skips. Checks take their material by role from [`crate::corpus`].
pub fn sample_library() -> Result<std::path::PathBuf, String> {
    crate::corpus::Corpus::open()
        .map(|c| c.root)
        .map_err(|s| s.0)
}

/// `spice/<name>.cir`, parsed.
pub fn deck(name: &str) -> Netlist {
    let path = fixtures().join(format!("spice/{name}.cir"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Netlist::parse_spice(&text).unwrap_or_else(|e| panic!("{}: {e:?}", path.display()))
}

/// `netlist` with every device's stored charge taken out (junction and
/// overlap capacitances, transit times, interelectrode capacitances, and
/// the capacitors a deck names `cg…` or `cp…` for a tube's): the static
/// circuit, for showing that a reference is one the charge decides.
pub fn without_charge(netlist: &Netlist) -> Netlist {
    let mut out = netlist.clone();
    let names: Vec<String> = netlist.elements().iter().map(|e| e.name.clone()).collect();
    for name in names {
        let mut kind = out.element(&name).unwrap().kind.clone();
        match &mut kind {
            ElementKind::Diode { diode, .. } => {
                diode.capacitance.zero_bias_farads = 0.0;
                diode.transit_seconds = 0.0;
            }
            ElementKind::Bjt { bjt, .. } => *bjt = bjt.without_charge(),
            ElementKind::Jfet { jfet, .. } => {
                jfet.gate_source_capacitance.zero_bias_farads = 0.0;
                jfet.gate_drain_capacitance.zero_bias_farads = 0.0;
            }
            ElementKind::Mosfet { mosfet, .. } => {
                mosfet.gate_source_overlap_farads = 0.0;
                mosfet.gate_drain_overlap_farads = 0.0;
                mosfet.gate_bulk_overlap_farads = 0.0;
                mosfet.bulk_drain_capacitance.zero_bias_farads = 0.0;
                mosfet.bulk_source_capacitance.zero_bias_farads = 0.0;
            }
            ElementKind::Triode { capacitances, .. } => {
                *capacitances = triode::Interelectrode::NONE
            }
            ElementKind::Pentode { capacitances, .. } => {
                *capacitances = pentode::Interelectrode::NONE
            }
            ElementKind::Capacitor { .. } if name.starts_with("cg") || name.starts_with("cp") => {
                out.remove(&name);
                continue;
            }
            _ => continue,
        }
        out.remove(&name);
        out.add(&name, kind).unwrap();
    }
    out
}

/// One check at one rate, against its budget.
#[derive(Clone, Debug)]
pub struct Row {
    pub check: Check,
    pub rate: f64,
    pub class: Rates,
    pub measurement: Measurement,
    pub budget: Option<Budget>,
}

impl Row {
    /// Over budget: the first error (or for aliasing, the level) above
    /// its budget, or the second above its own.
    pub fn failed(&self) -> bool {
        let Some(b) = self.budget else { return false };
        let over = |e: f64, b: f64| e.is_nan() || e > b;
        over(self.measurement.first.error, b.first)
            || b.second.is_some_and(|s| {
                self.check.second_unit().is_some() && over(self.measurement.second.error, s)
            })
    }
}

/// The matrix: every check at every rate.
#[derive(Clone, Debug)]
#[must_use = "a characterisation fails nothing until asserted"]
pub struct Characterisation {
    pub name: String,
    pub against: String,
    pub tier: Tier,
    pub rows: Vec<Row>,
    /// The model's own table at each rate (its fingerprint).
    pub tables: Vec<(f64, Table)>,
    /// Why nothing ran (an absent capture).
    pub skipped: Option<String>,
    /// Newton solves that hit their cap, over every run.
    pub capped: u64,
    /// Wall-clock seconds the model took over every rate.
    pub seconds: f64,
    pub plan: Plan,
    /// The reference the rows were compared with, and its description.
    pub reference: Option<(String, Table)>,
    /// What ran, for the fingerprint.
    pub model: String,
    pub catalogue: Option<String>,
    /// The nonlinear kernels (C12), when asked for.
    pub kernels: Option<kernels::KernelSet>,
}

impl Characterisation {
    pub fn passed(&self) -> bool {
        self.capped == 0 && self.rows.iter().all(|r| !r.failed())
    }

    /// The row for `check` at `rate`.
    pub fn row(&self, check: Check, rate: f64) -> Option<&Row> {
        self.rows
            .iter()
            .find(|r| r.check == check && r.rate == rate)
    }

    /// The model's T0 tables as its fingerprint (DSP.md R18): the first
    /// table is the oversampled rate's (both, when the model ran at one
    /// rate), the rest the shipping rates'. Metrics and plots are not
    /// computed here ([`Fingerprint::pin`] does when blessing).
    pub fn fingerprint(&self) -> Fingerprint {
        let tables = self
            .tables
            .iter()
            .enumerate()
            .map(|(i, (rate, t))| {
                let role = match (i, self.tables.len()) {
                    (_, 1) => fingerprint::Role::Both,
                    (0, _) => fingerprint::Role::Oversampled,
                    _ => fingerprint::Role::Shipping,
                };
                (*rate, role, t.clone())
            })
            .collect();
        Fingerprint::new(
            &self.name,
            &self.model,
            self.catalogue.as_deref(),
            tables,
            self.reference.as_ref().map(|r| r.0.as_str()),
            None,
            None,
        )
        .with_kernels(self.kernels.as_ref().map(kernels::KernelSet::record))
    }

    /// Hold the T0 matrix to the committed fingerprint (re-bless with
    /// `STAVE_BLESS=1`): panics naming every characteristic that moved.
    /// Nothing to pin for a skipped case or another tier.
    #[track_caller]
    pub fn pinned(self) -> Self {
        if self.skipped.is_none() && self.tier == Tier::T0 {
            self.fingerprint()
                .pin(&self.plan, self.reference.as_ref().map(|r| &r.1));
        }
        self
    }

    /// Print the matrix and panic if any check is over its budget or any
    /// solve hit its cap.
    #[track_caller]
    pub fn assert(self) {
        println!("{self}");
        assert!(self.passed(), "{self}");
    }
}

fn number(x: f64, unit: &str) -> String {
    if unit == "dBc" || unit == "dB NMR" {
        format!("{x:.1} {unit}")
    } else {
        format!("{x:.2e} {unit}")
    }
}

impl fmt::Display for Characterisation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(skip) = &self.skipped {
            return write!(f, "characterise `{}`: {skip}", self.name);
        }
        let verdict = if self.passed() { "ok" } else { "FAILED" };
        writeln!(
            f,
            "characterise `{}` {:?} {verdict} in {:.2} s: against {}",
            self.name, self.tier, self.seconds, self.against
        )?;
        if self.capped > 0 {
            writeln!(f, "  {} Newton solves hit their cap", self.capped)?;
        }
        for r in &self.rows {
            let m = &r.measurement;
            let unit = r.check.unit();
            let mut error = number(m.first.error, unit);
            let mut budget = r.budget.map_or("—".into(), |b| number(b.first, unit));
            if let Some(second) = r.check.second_unit() {
                if !m.second.at.is_empty() || r.budget.and_then(|b| b.second).is_some() {
                    error.push_str(&format!(" / {}", number(m.second.error, second)));
                    if let Some(s) = r.budget.and_then(|b| b.second) {
                        budget.push_str(&format!(" / {}", number(s, second)));
                    }
                }
            }
            let mark = if r.failed() {
                "OVER"
            } else if r.budget.is_none() {
                "    "
            } else {
                "ok  "
            };
            writeln!(
                f,
                "  {mark} {:<22} {:>7.1} kHz {:<4} {:<26} budget {:<24} worst {}{}",
                r.check.name(),
                r.rate / 1e3,
                if r.class == Rates::Oversampled {
                    "os"
                } else {
                    "host"
                },
                error,
                budget,
                m.first.at,
                if m.second.at.is_empty() {
                    String::new()
                } else {
                    format!("; {}", m.second.at)
                }
            )?;
        }
        Ok(())
    }
}
