//! Anti-aliasing budgets (DSP.md R5): every nonlinear stage and every
//! oscillator, at 44.1 and 48 kHz with its default anti-aliasing, held to
//! a budget by audibility first: the A-weighted noise-to-mask ratio
//! (ANMR, Kahles et al. 2019; DSP.md R19) of a tone stepped over the
//! piano's range (27.5 Hz – 4186 Hz, 15 steps; 8 for the circuits) at or
//! under −10 dB, where aliasing becomes audible
//! ([`stave_measure::aliasing::anmr`]). A row above it, or recorded
//! within 1 dB under it (where another platform's `libm` would cross
//! the line on nothing), is a finding,
//! held 3 dB above its recorded ANMR so it cannot get worse unnoticed:
//! mostly the comparison rows at 1× and 2×, the polyBLEP oscillators,
//! the ADAA curves at 1× and two of the learned fixtures. Most worst
//! steps are the top of the piano, where a hot tone's upper harmonics
//! fold back below 20 kHz; the second-order ADAA's is its lowest
//! (27–29 Hz): broadband error that an A-weighted low tone cannot mask.
//! Second, every row keeps its budget on the worst inharmonic energy of
//! a stepped tone (A4, [`stave_measure::aliasing`]), in dB below the
//! fundamental.
//!
//! The budget binds the inharmonic energy at or below 20 kHz, the
//! enforceable claim (stave-measure's crate docs say why: a half-band
//! decimator's shoulder folds onto the band above 20 kHz by design).
//! The rows are blessed data ([`stave_measure::budget`]), a sheet per
//! test in `aliasing_budgets/`: `stage, rate, audible, full band, ANMR`,
//! the values measured when the row was last blessed. A budget sits 2 dB
//! above its recorded audible figure, rounded up to a whole dB
//! ([`AUDIBLE`]): the margin absorbs platform `libm` differences, not
//! regressions. The test prints every row's current measurement;
//! `STAVE_BLESS=1 cargo test -p stave-dsp --test it aliasing_budgets::`
//! records the rows that tightened (the full band's figure with them).
//! A sheet's rows are the ones its test's table names, each once, and
//! every sheet has its test ([`budget::agree`]).
//!
//! Defaults, as each stage documents them: the triode stage and the
//! curves run first-order ADAA (or second, as named) at the host rate,
//! with no oversampler; the diode clipper and the smooth saturator run
//! in a 4x region (`Oversampled2x::front(nested(..))`); the nonlinear
//! filters (S1) in the region each documents: the ladders and the
//! Sallen–Key at 4x, the Korg35 at 2x (`Oversampled2x::front`).
//!
//! Learned stages (M7) run as they ship: at their own rate, no
//! oversampler — a capture network's aliasing at its trained rate is
//! part of what it learned. The `.nam` fixtures (`tests/reference/nam/`)
//! and random networks of the standard sizes (Neural Amp Modeler's
//! 16 + 8-channel WaveNet with weights in ±0.125 — the datasheet's ±0.5
//! saturates all twenty layers into a fold generator no trained capture
//! resembles — and the datasheet's one-layer 16-unit LSTM and GRU) are measured at 44.1 and 48 kHz as if trained
//! there (the same weights, `RatePolicy::Any`), and each recurrent
//! network once more as a 48 kHz network at 44.1 kHz through
//! `RatePolicy::Interpolated`. The figures are not a quality ranking —
//! random weights alias as they happen to — but a drift detector; each
//! row also prints Sato & Smith's aliasing-to-signal ratio (ASR).
//!
//! The circuits (DSP.md A1) run every way instead, so each row compares:
//! 1×, 2× and 4× (`Oversampled::linear`), each without and with stateful
//! ADAA, a test per circuit, rate and setting so they run in parallel
//! within the harness's time limit (the same rule for budgets): the WDF
//! clipper's root and the op-amp clipper's one-port in closed form, the
//! rest by Lobatto quadrature (`Dk::adaa_mean`). Drives: the clippers
//! ×10 and ×1, the cathode's grid ×4 (2 V peak), the Fuzz Face 0.5 V,
//! the Tube Screamer 0.5 V on its 4.5 V reference. The quadrature rows
//! gain far less than closed form, and the cathode at 4× is at the floor
//! either way: findings, recorded as measured, not budgets to chase.

use stave_dsp::circuit::methods::adaa::Antialiasing;
use stave_dsp::circuit::methods::dk::Dk;
use stave_dsp::circuit::netlist::Netlist;
use stave_dsp::circuit::Circuit;
use stave_dsp::learned::{nam, Gru, LoadError, RatePolicy};
use stave_dsp::primitives::filters::korg35::Korg35;
use stave_dsp::primitives::filters::ladder::{Huovilainen, Stinchcombe};
use stave_dsp::primitives::filters::sallen_key::SallenKey;
use stave_dsp::units::{db, hz, Db, Hz};
use stave_dsp::{
    Adaa, AdaaOrder, CurveStage, DiodeClipper, DiodeClipperConfig, Osc, Oversampled, Oversampled2x,
    PairSolver, Shockley, SmoothSat, Stage, Triode, Waveform, Wavetable,
};
use stave_measure::aliasing::{Aliasing, AnmrSweep, SteppedTone};
use stave_measure::budget::{self, cell, decimals, decimals_up, hold, Rule, Sheet};
use stave_measure::par;
use stave_measure::perceptual::nmr::AUDIBLE_ANMR_DB;
use stave_measure::system::System;

/// A row's budget on its audible inharmonic energy: 2 dB above the
/// record, rounded up to a whole dB.
const AUDIBLE: Rule = Rule {
    round: |db| decimals_up(db, 1),
    budget: |db| (db + 2.0).ceil(),
};

/// A row's ANMR budget: −10 dB (inaudible, Kahles et al. 2019), or for
/// a finding — a record above it, or within [`budget::GUARD`] under it —
/// 3 dB above the record ([`budget::threshold`]).
const ANMR: Rule = Rule {
    round: |db| decimals_up(db, 1),
    budget: |db| budget::threshold(db, AUDIBLE_ANMR_DB, |db| decimals(db + 3.0, 1)),
};

/// The nonlinear stages' tone, stepped from 500 Hz to 12 kHz.
fn stage_sweep(rate: f64) -> SteppedTone {
    SteppedTone {
        sample_rate: rate,
        amplitude: 0.5,
        low_hz: 500.0,
        high_hz: 12_000.0,
        steps: 6,
        ..SteppedTone::default()
    }
}

/// The oscillators' tone, stepped from 110 Hz to 5 kHz.
fn oscillator_sweep(rate: f64) -> SteppedTone {
    SteppedTone {
        sample_rate: rate,
        low_hz: 110.0,
        high_hz: 5_000.0,
        steps: 6,
        ..SteppedTone::default()
    }
}

/// `tanh`, tabulated over ±8 and run at drive 6.
fn tanh_curve() -> CurveStage {
    let mut c = CurveStage::from_fn(-8.0, 8.0, 0.0, f64::tanh);
    c.pending_mut().drive = 6.0;
    c
}

/// A row's measurement: its stage on `sweep`, prepared at the rate.
type Measure = fn(&SteppedTone, Mode, f32) -> Measured;

/// `name`'s measurement in `table`.
fn find<T: Copy>(table: &[(&str, T)], name: &str) -> T {
    table
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("nothing measures {name}"))
        .1
}

/// Each of `names` at 44.1 and 48 kHz: a sheet's rows.
fn at_both_rates<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<(String, f64)> {
    names
        .into_iter()
        .flat_map(|name| [44_100.0, 48_000.0].map(|rate| (name.to_owned(), rate)))
        .collect()
}

/// The nonlinear stages, each as it is by default.
const STAGES: [(&str, Measure); 9] = [
    ("Triode (ADAA 1st order, 1x)", |sweep, mode, fs| {
        through(sweep, mode, || {
            let mut t = Triode::new();
            t.prepare(fs);
            t.set_grid_drive(77.0);
            move |x: f32| t.tick(x)
        })
    }),
    ("DiodeClipper x10 (Newton, 4x)", |sweep, mode, fs| {
        through(sweep, mode, || {
            let clipper = DiodeClipper::new(DiodeClipperConfig {
                input_ohms: 2.2e3,
                capacitor_farads: 10e-9,
                diode: Shockley::N4148,
                solver: PairSolver::default(),
            });
            let mut os = Oversampled2x::front(Oversampled2x::nested(clipper));
            os.prepare(fs);
            move |x: f32| os.tick(10.0 * x)
        })
    }),
    ("SmoothSat (drive 1.6, 4x)", |sweep, mode, fs| {
        through(sweep, mode, || {
            let mut s = SmoothSat::new();
            s.prepare(fs);
            s.set_drive(1.6);
            let mut os = Oversampled2x::front(Oversampled2x::nested(()));
            os.prepare(fs);
            move |x: f32| {
                let pre = s.tick_pre(x);
                let shaped = os.tick_with(pre, |inner, a| inner.tick_with(a, |(), b| s.shape(b)));
                s.tick_post(shaped)
            }
        })
    }),
    (
        "CurveStage tanh(6x) (ADAA 1st order, 1x)",
        |sweep, mode, fs| {
            through(sweep, mode, || {
                let mut c = tanh_curve();
                c.prepare(fs);
                move |x: f32| c.tick(x)
            })
        },
    ),
    ("Adaa 2nd order tanh(6x) (1x)", |sweep, mode, _| {
        through(sweep, mode, || {
            let c = tanh_curve();
            let mut adaa = Adaa::new(AdaaOrder::Second);
            move |x: f32| {
                let framed = c.curve().framed(0.0, 6.0, 1.0);
                adaa.tick(&framed, f64::from(x)) as f32
            }
        })
    }),
    ("Ladder (Huovilainen, +12 dB, 4x)", |sweep, mode, fs| {
        filter(sweep, mode, fs, 4, Huovilainen::new(hz(8_000.0), 0.5))
    }),
    ("Ladder (Stinchcombe, +12 dB, 4x)", |sweep, mode, fs| {
        filter(sweep, mode, fs, 4, Stinchcombe::new(hz(8_000.0), 0.5))
    }),
    ("SallenKey (+12 dB, 4x)", |sweep, mode, fs| {
        filter(sweep, mode, fs, 4, SallenKey::new(hz(8_000.0), 0.5))
    }),
    ("Korg35 (+12 dB, 2x)", |sweep, mode, fs| {
        filter(sweep, mode, fs, 2, Korg35::new(hz(8_000.0), 0.5))
    }),
];

fn measure_stage(name: &str, rate: f64, mode: Mode) -> Measured {
    let sweep = sweep_for(mode, stage_sweep(rate), ANMR_STEPS);
    find(&STAGES, name)(&sweep, mode, rate as f32)
}

/// A nonlinear filter (S1) at cutoff 8 kHz, resonance 0.5, +12 dB of
/// drive, in its documented default region: `Oversampled2x::front` at
/// `factor` 2, `front(nested(..))` at 4.
fn filter<F: Stage + Clone + Drive + Sync + 'static>(
    sweep: &SteppedTone,
    mode: Mode,
    fs: f32,
    factor: u32,
    f: F,
) -> Measured {
    through(sweep, mode, move || {
        let mut f = f.clone();
        f.drive(db(12.0));
        let mut region: Box<dyn Stage> = if factor == 4 {
            Box::new(Oversampled2x::front(Oversampled2x::nested(f)))
        } else {
            Box::new(Oversampled2x::front(f))
        };
        region.prepare(fs);
        move |x: f32| region.tick(x)
    })
}

/// The filters' drive setter, for [`filter`].
trait Drive {
    fn drive(&mut self, drive: Db);
}

macro_rules! drive {
    ($($t:ty),*) => {$(
        impl Drive for $t {
            fn drive(&mut self, drive: Db) {
                self.set_drive(drive);
            }
        }
    )*};
}
drive!(Huovilainen, Stinchcombe, SallenKey, Korg35);

/// An oscillator `make`s at `shape`, free or hard-synced.
fn oscillator(
    sweep: &SteppedTone,
    mode: Mode,
    fs: f32,
    make: fn(Waveform) -> Osc,
    shape: Waveform,
    sync: bool,
) -> Measured {
    generated(sweep, mode, move |hz| {
        let mut o = make(shape);
        o.prepare(fs);
        if sync {
            // The output repeats at the master: the measured tone.
            o.set_frequency(Hz::new((hz * 1.7) as f32));
            o.set_sync(Some(Hz::new(hz as f32)));
        } else {
            o.set_frequency(Hz::new(hz as f32));
        }
        move |_: f32| o.tick(0.0)
    })
}

const OSCILLATORS: [(&str, Measure); 9] = [
    ("Osc saw (polyBLEP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::new, Waveform::Saw, false)
    }),
    ("Osc square (polyBLEP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::new, Waveform::Square, false)
    }),
    ("Osc triangle (polyBLAMP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::new, Waveform::Triangle, false)
    }),
    ("Osc saw hard sync (polyBLEP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::new, Waveform::Saw, true)
    }),
    ("Osc saw (minBLEP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::min_blep, Waveform::Saw, false)
    }),
    ("Osc square (minBLEP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::min_blep, Waveform::Square, false)
    }),
    ("Osc triangle (minBLAMP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::min_blep, Waveform::Triangle, false)
    }),
    ("Osc saw hard sync (minBLEP)", |sweep, mode, fs| {
        oscillator(sweep, mode, fs, Osc::min_blep, Waveform::Saw, true)
    }),
    ("Wavetable saw", |sweep, mode, fs| {
        let table = Wavetable::new(Waveform::Saw);
        generated(sweep, mode, move |hz| {
            let mut w = table.clone();
            w.prepare(fs);
            w.set_frequency(Hz::new(hz as f32));
            move |_: f32| w.tick(0.0)
        })
    }),
];

fn measure_oscillator(name: &str, rate: f64, mode: Mode) -> Measured {
    let sweep = sweep_for(mode, oscillator_sweep(rate), ANMR_STEPS);
    find(&OSCILLATORS, name)(&sweep, mode, rate as f32)
}

/// A circuit's sheet: the circuit at 1×, 2× and 4× at one rate, plain
/// or with stateful ADAA.
fn check_circuit(test: &str, circuit: &str, antialiasing: Antialiasing, rate: f64) {
    let suffix = match antialiasing {
        Antialiasing::None => "",
        Antialiasing::Adaa => " ADAA",
    };
    let rows: Vec<(String, f64)> = [1, 2, 4]
        .iter()
        .map(|factor| (format!("{circuit} {factor}x{suffix}"), rate))
        .collect();
    check(test, &rows, measure_circuit);
}

/// A circuit row's name: `"<circuit> <factor>x[ ADAA]"`.
fn measure_circuit(name: &str, rate: f64, mode: Mode) -> Measured {
    let (circuit, adaa) = match name.strip_suffix(" ADAA") {
        Some(c) => (c, true),
        None => (name, false),
    };
    let (circuit, factor) = circuit.rsplit_once(' ').expect("a factor");
    let factor: u32 = factor.trim_end_matches('x').parse().expect("a factor");
    let antialiasing = if adaa {
        Antialiasing::Adaa
    } else {
        Antialiasing::None
    };
    let sweep = sweep_for(mode, stage_sweep(rate), CIRCUIT_ANMR_STEPS);
    let fs = rate as f32;
    if circuit == "DiodeClipper x10 (WDF)" {
        return through(&sweep, mode, || {
            let mut clipper = DiodeClipper::new(DiodeClipperConfig {
                input_ohms: 2.2e3,
                capacitor_farads: 10e-9,
                diode: Shockley::N4148,
                solver: PairSolver::default(),
            });
            clipper.set_antialiasing(antialiasing);
            let mut os = Oversampled::linear(clipper, factor);
            os.prepare(fs);
            move |x: f32| os.tick(10.0 * x)
        });
    }
    // (deck, driven source, gain, the input's DC offset)
    let (deck, source, gain, offset) = match circuit {
        "Circuit<Dk> diode clipper x10 (RS)" => (
            include_str!("../../stave-test/spice/diode_clipper.cir"),
            "v1",
            10.0,
            0.0,
        ),
        "Circuit<Dk> op-amp clipper" => (
            include_str!("../../stave-test/spice/opamp_clipper.cir"),
            "v1",
            1.0,
            0.0,
        ),
        "Circuit<Dk> common cathode x4" => (
            include_str!("../../stave-test/spice/common_cathode.cir"),
            "v1",
            4.0,
            0.0,
        ),
        "Circuit<Dk> fuzz face" => (
            // The static deck: these budgets predate device charge (DSP.md R11).
            include_str!("../../stave-test/spice/fuzz_face_static.cir"),
            "vin",
            1.0,
            0.0,
        ),
        "Circuit<Dk> tube screamer" => (
            include_str!("../../stave-test/spice/tube_screamer.cir"),
            "v1",
            1.0,
            4.5,
        ),
        other => panic!("no circuit {other}"),
    };
    let netlist = Netlist::parse_spice(deck).unwrap();
    through(&sweep, mode, || {
        let mut c = Circuit::<Dk>::new(&netlist).unwrap();
        c.drive(source).unwrap();
        c.set_antialiasing(antialiasing);
        let mut os = Oversampled::linear(c, factor);
        os.prepare(fs);
        // Settle on the input's offset, then measure about where it rests
        // (a plate at 200 V is subtracted in f64, not lost in f32).
        for _ in 0..(rate as usize / 10) {
            os.tick(offset as f32);
        }
        let rest = f64::from(os.tick(offset as f32));
        move |x: f32| (f64::from(os.tick((offset + gain * f64::from(x)) as f32)) - rest) as f32
    })
}

/// Weights in ±0.5·`scale` from an LCG, rounded so the JSON stays short
/// (the datasheet's generator: at scale 1 the random networks are its
/// networks).
fn weights(n: usize, scale: f32) -> String {
    let mut lcg: u32 = 11;
    let w: Vec<String> = (0..n)
        .map(|_| {
            lcg = lcg.wrapping_mul(1664525).wrapping_add(1013904223);
            format!(
                "{:.4}",
                scale * ((lcg >> 8) as f32 / (1u32 << 24) as f32 - 0.5)
            )
        })
        .collect();
    format!("[{}]", w.join(","))
}

/// A `.nam` network with `{w}` standing for as many weights as the
/// loader says the architecture needs.
fn random_network(template: &str, scale: f32) -> nam::Network {
    let expected = match nam::parse(&template.replace("{w}", "[]")) {
        Err(LoadError::Weights { expected, .. }) => expected,
        other => panic!("{other:?}"),
    };
    nam::parse(&template.replace("{w}", &weights(expected, scale)))
        .unwrap()
        .network
}

/// A learned stage, as `nam::Network` or `Gru`, under a rate policy.
#[derive(Clone)]
enum Learned {
    Nam(nam::Network),
    Gru(Gru),
}

impl Learned {
    fn with(&self, policy: RatePolicy) -> Box<dyn Stage> {
        match self.clone() {
            Learned::Nam(mut n) => {
                n.set_rate_policy(policy);
                Box::new(n)
            }
            Learned::Gru(mut g) => {
                g.set_rate_policy(policy);
                Box::new(g)
            }
        }
    }
}

/// A `.nam` fixture's network at `size`.
fn file(text: &str, size: usize) -> Learned {
    Learned::Nam(nam::parse(text).unwrap().network_at(size))
}

/// A row's learned stage, built.
type Build = fn() -> Learned;

/// The learned stages: the fixtures and random networks of the standard
/// sizes.
const LEARNED: [(&str, Build); 10] = [
    ("WaveNet standard (fixture)", || {
        file(include_str!("reference/nam/wavenet_standard.nam"), 0)
    }),
    ("WaveNet packed (fixture)", || {
        file(include_str!("reference/nam/wavenet_packed.nam"), 0)
    }),
    ("WaveNet mixed (fixture)", || {
        file(include_str!("reference/nam/wavenet_mixed.nam"), 0)
    }),
    ("Slimmable WaveNet, 1 of 4 channels (fixture)", || {
        file(include_str!("reference/nam/slimmable_gated.nam"), 0)
    }),
    ("Slimmable WaveNet, 4 of 4 channels (fixture)", || {
        file(include_str!("reference/nam/slimmable_gated.nam"), 3)
    }),
    ("LSTM 2 x 5 (fixture)", || {
        file(include_str!("reference/nam/lstm.nam"), 0)
    }),
    ("GRU 2 x 4 (fixture)", || {
        Learned::Gru(Gru::parse(include_str!("reference/nam/gru.json")).unwrap())
    }),
    ("WaveNet NAM standard (random, ±0.125)", || {
        let array = |input: u32, channels: u32, head: u32, bias: bool| {
            format!(
                r#"{{"input_size":{input},"condition_size":1,"channels":{channels},"head_size":{head},
                    "kernel_size":3,"dilations":[1,2,4,8,16,32,64,128,256,512],"activation":"Tanh",
                    "gated":false,"head_bias":{bias}}}"#
            )
        };
        Learned::Nam(random_network(
            &format!(
                r#"{{"version":"0.5.4","architecture":"WaveNet","sample_rate":48000,
                "config":{{"layers":[{},{}],"head":null,"head_scale":0.02}},"weights":{{w}}}}"#,
                array(1, 16, 8, false),
                array(16, 8, 1, true)
            ),
            0.25,
        ))
    }),
    ("LSTM 1 x 16 (random)", || {
        Learned::Nam(random_network(
            r#"{"version":"0.5.4","architecture":"LSTM","sample_rate":48000,
            "config":{"input_size":1,"hidden_size":16,"num_layers":1},"weights":{w}}"#,
            1.0,
        ))
    }),
    ("GRU 1 x 16 (random)", || {
        let w = weights(3 * 16 * 17 + 6 * 16 + 17, 1.0);
        Learned::Gru(
            Gru::parse(&format!(
                r#"{{"input_size":1,"hidden_size":16,"num_layers":1,"sample_rate":48000,"weights":{w}}}"#
            ))
            .unwrap(),
        )
    }),
];

/// The recurrent networks, each also run as a 48 kHz network at 44.1 kHz.
const INTERPOLATED: [&str; 4] = [
    "LSTM 2 x 5 (fixture)",
    "GRU 2 x 4 (fixture)",
    "LSTM 1 x 16 (random)",
    "GRU 1 x 16 (random)",
];

/// The learned sheet's rows: every stage at both rates as if trained
/// there, and [`INTERPOLATED`] at 44.1 kHz.
fn learned_rows() -> Vec<(String, f64)> {
    let mut rows = at_both_rates(LEARNED.iter().map(|l| l.0));
    rows.extend(
        INTERPOLATED
            .iter()
            .map(|name| (format!("{name}, 48 kHz, Interpolated"), 44_100.0)),
    );
    rows
}

/// A row ending "Interpolated" runs a 48 kHz network at the row's rate
/// through `RatePolicy::Interpolated`; any other runs the network as if
/// trained at the row's rate (`RatePolicy::Any`).
fn measure_learned(name: &str, rate: f64, mode: Mode) -> Measured {
    let policy = if name.ends_with("Interpolated") {
        RatePolicy::Interpolated
    } else {
        RatePolicy::Any
    };
    // A row's stage is its name up to ", 48 kHz".
    let network = find(&LEARNED, name.split(", 48 kHz").next().unwrap())();
    let fs = rate as f32;
    through(
        &sweep_for(mode, stage_sweep(rate), ANMR_STEPS),
        mode,
        move || {
            let mut net = network.with(policy);
            net.prepare(fs);
            move |x: f32| net.tick(x)
        },
    )
}

/// What a row measures: the stepped tone's figures in dB (the recorded
/// rows), or its ANMR over the piano (the audibility budget).
#[derive(Copy, Clone, Debug, PartialEq)]
enum Mode {
    Db,
    Anmr,
}

enum Measured {
    Db(Aliasing),
    Anmr(AnmrSweep),
}

impl Measured {
    fn db(self) -> Aliasing {
        match self {
            Measured::Db(a) => a,
            Measured::Anmr(_) => unreachable!("measured the ANMR"),
        }
    }

    fn anmr(self) -> AnmrSweep {
        match self {
            Measured::Anmr(a) => a,
            Measured::Db(_) => unreachable!("measured in dB"),
        }
    }
}

/// The ANMR's steps over the piano's range: about one every half
/// octave (every semitone is the characterisation's T1 sweep), and
/// about one an octave for the circuits, whose Newton solves at 4×
/// cost the most.
const ANMR_STEPS: usize = 15;
const CIRCUIT_ANMR_STEPS: usize = 8;

/// The row's sweep for `mode`: its own, or the piano's range in `steps`
/// with the row's amplitude, window and warm-up.
fn sweep_for(mode: Mode, base: SteppedTone, steps: usize) -> SteppedTone {
    match mode {
        Mode::Db => base,
        Mode::Anmr => SteppedTone {
            low_hz: 27.5,
            high_hz: 4_186.0,
            steps,
            ..base
        },
    }
}

/// The sweep's steps through fresh systems from `make`, on
/// [`par::threads`].
fn through<S: System>(sweep: &SteppedTone, mode: Mode, make: impl Fn() -> S + Sync) -> Measured {
    match mode {
        Mode::Db => Measured::Db(sweep.through(par::threads(), make)),
        Mode::Anmr => Measured::Anmr(sweep.anmr_through(par::threads(), make)),
    }
}

/// The sweep's steps from fresh generators, on [`par::threads`].
fn generated<G: System>(
    sweep: &SteppedTone,
    mode: Mode,
    make: impl Fn(f64) -> G + Sync,
) -> Measured {
    match mode {
        Mode::Db => Measured::Db(sweep.generated(par::threads(), make)),
        Mode::Anmr => Measured::Anmr(sweep.anmr_generated(par::threads(), make)),
    }
}

/// Where the sheets are.
fn sheets() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/aliasing_budgets")
}

/// Hold every row of the test's sheet (`aliasing_budgets/<test>.tsv`) to
/// its budgets, naming each row over one; `STAVE_BLESS=1` records the
/// rows that tightened, and gives a row to what the test measures and
/// the sheet lacks. The sheet's rows are `rows`, what the test measures,
/// each once.
fn check(test: &str, rows: &[(String, f64)], measure: impl Fn(&str, f64, Mode) -> Measured) {
    let path = sheets().join(format!("{test}.tsv"));
    let bless = budget::blessing();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut sheet = Sheet::parse(&text);
    let committed = sheet.clone();
    let named = |row: &[String]| row[..row.len().min(2)].join(" at ");
    if bless {
        // A row the test measures and the sheet lacks: its records to come.
        for (stage, rate) in rows {
            if !sheet
                .rows()
                .any(|row| named(row) == format!("{stage} at {rate}"))
            {
                let mut row = vec![stage.clone(), rate.to_string()];
                row.extend(["?"; 3].map(String::from));
                sheet.push(row);
            }
        }
    }
    if let Err(e) = budget::agree(
        sheet.rows().map(named),
        rows.iter()
            .map(|(stage, rate)| format!("{stage} at {rate}")),
    ) {
        panic!("{}: {e}", path.display());
    }
    let mut failures = Vec::new();
    for row in sheet.rows_mut() {
        let [stage, rate, audible, full, anmr] = row.as_mut_slice() else {
            panic!(
                "{}: not `stage, rate, audible, full band, ANMR`: {row:?}",
                path.display()
            );
        };
        let at = format!("{stage} at {rate} Hz");
        let rate: f64 = rate.parse().unwrap_or_else(|e| panic!("{at}: {e}"));
        let read = |text: &str| cell(text).unwrap_or_else(|e| panic!("{at}: {e}"));

        let worst = measure(stage, rate, Mode::Anmr).anmr().worst();
        let mut record = read(anmr);
        let held = hold(&mut record, worst.anmr_db, ANMR, bless);
        println!(
            "{stage:<42} {:>4.1} kHz  ANMR {:>6.1} dB at {:>5.0} Hz (recorded {}{})",
            rate / 1e3,
            worst.anmr_db,
            worst.hz,
            budget::text(record),
            match &held {
                Ok(budget) if worst.anmr_db > AUDIBLE_ANMR_DB =>
                    format!(", a FINDING held to {budget:.1}"),
                Ok(budget) if *budget > AUDIBLE_ANMR_DB =>
                    format!(", near the threshold, held to {budget:.1}"),
                Ok(budget) => format!(", budget {budget:.1}"),
                Err(_) => String::new(),
            }
        );
        if let Err(e) = held {
            failures.push(format!("{at}: ANMR at {:.0} Hz {e}", worst.hz));
        }
        *anmr = budget::text(record);

        let report = measure(stage, rate, Mode::Db).db();
        let (heard, whole) = (report.worst_audible(), report.worst());
        let mut record = read(audible);
        let before = record;
        let held = hold(&mut record, heard.audible_db, AUDIBLE, bless);
        // The full band's figure is the one measured with the audible
        // record: a record of its own, never a budget.
        let mut beside = read(full);
        if record != before {
            beside = Some(budget::Record {
                measured: (AUDIBLE.round)(whole.inharmonic_db),
                set: None,
            });
        }
        match beside {
            Some(budget::Record { set: None, .. }) => {}
            Some(_) => failures.push(format!("{at}: the full band holds no budget: {full}")),
            None if record.is_some() => {
                failures.push(format!("{at}: no full band beside its audible record"));
            }
            None => {}
        }
        *full = budget::text(beside);
        println!(
            "{stage:<42} {:>4.1} kHz  audible {:>7.1} dB at {:>5.0} Hz (recorded {}{})  full band {:>7.1} dB (recorded {full}), loudest bin {:>6.1} dB at {:>5.0} Hz, ASR {:.2e} at {:>5.0} Hz",
            rate / 1e3,
            heard.audible_db,
            heard.hz,
            budget::text(record),
            held.as_ref().map_or(String::new(), |b| format!(", budget {b:.1}")),
            whole.inharmonic_db,
            whole.worst_db,
            whole.worst_hz,
            report.worst_asr().asr,
            report.worst_asr().hz
        );
        if let Err(e) = held {
            failures.push(format!("{at}: audible at {:.0} Hz {e}", heard.hz));
        }
        *audible = budget::text(record);
    }
    if sheet != committed {
        std::fs::write(&path, sheet.to_string()).unwrap();
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Every sheet is a test's: a `.tsv` no test above opens holds nothing.
#[test]
fn every_alias_sheet_has_its_test() {
    let source = include_str!("aliasing_budgets.rs");
    let files: Vec<String> = std::fs::read_dir(sheets())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(files.len() >= 27, "{} sheets", files.len());
    let opened = files.iter().filter(|sheet| {
        sheet
            .strip_suffix(".tsv")
            .is_some_and(|test| source.contains(&format!("fn {test}()")))
    });
    if let Err(e) = budget::agree(files.iter(), opened) {
        panic!("{}: no test opens it: {e}", sheets().display());
    }
}

// A test per sheet, named for it, each written out: the model catalogue
// (tools/docsite) links a stage to the test that verifies it by finding
// its `fn` here.

#[test]
#[cfg_attr(miri, ignore)]
fn nonlinear_stages_hold_their_alias_budgets() {
    check(
        "nonlinear_stages_hold_their_alias_budgets",
        &at_both_rates(STAGES.iter().map(|s| s.0)),
        measure_stage,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn oscillators_hold_their_alias_budgets() {
    check(
        "oscillators_hold_their_alias_budgets",
        &at_both_rates(OSCILLATORS.iter().map(|o| o.0)),
        measure_oscillator,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn wdf_diode_clipper_plain_44k_holds_its_alias_budgets() {
    check_circuit(
        "wdf_diode_clipper_plain_44k_holds_its_alias_budgets",
        "DiodeClipper x10 (WDF)",
        Antialiasing::None,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn wdf_diode_clipper_adaa_44k_holds_its_alias_budgets() {
    check_circuit(
        "wdf_diode_clipper_adaa_44k_holds_its_alias_budgets",
        "DiodeClipper x10 (WDF)",
        Antialiasing::Adaa,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn wdf_diode_clipper_plain_48k_holds_its_alias_budgets() {
    check_circuit(
        "wdf_diode_clipper_plain_48k_holds_its_alias_budgets",
        "DiodeClipper x10 (WDF)",
        Antialiasing::None,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn wdf_diode_clipper_adaa_48k_holds_its_alias_budgets() {
    check_circuit(
        "wdf_diode_clipper_adaa_48k_holds_its_alias_budgets",
        "DiodeClipper x10 (WDF)",
        Antialiasing::Adaa,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_diode_clipper_plain_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_diode_clipper_plain_44k_holds_its_alias_budgets",
        "Circuit<Dk> diode clipper x10 (RS)",
        Antialiasing::None,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_diode_clipper_adaa_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_diode_clipper_adaa_44k_holds_its_alias_budgets",
        "Circuit<Dk> diode clipper x10 (RS)",
        Antialiasing::Adaa,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_diode_clipper_plain_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_diode_clipper_plain_48k_holds_its_alias_budgets",
        "Circuit<Dk> diode clipper x10 (RS)",
        Antialiasing::None,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_diode_clipper_adaa_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_diode_clipper_adaa_48k_holds_its_alias_budgets",
        "Circuit<Dk> diode clipper x10 (RS)",
        Antialiasing::Adaa,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_opamp_clipper_plain_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_opamp_clipper_plain_44k_holds_its_alias_budgets",
        "Circuit<Dk> op-amp clipper",
        Antialiasing::None,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_opamp_clipper_adaa_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_opamp_clipper_adaa_44k_holds_its_alias_budgets",
        "Circuit<Dk> op-amp clipper",
        Antialiasing::Adaa,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_opamp_clipper_plain_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_opamp_clipper_plain_48k_holds_its_alias_budgets",
        "Circuit<Dk> op-amp clipper",
        Antialiasing::None,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_opamp_clipper_adaa_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_opamp_clipper_adaa_48k_holds_its_alias_budgets",
        "Circuit<Dk> op-amp clipper",
        Antialiasing::Adaa,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_common_cathode_plain_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_common_cathode_plain_44k_holds_its_alias_budgets",
        "Circuit<Dk> common cathode x4",
        Antialiasing::None,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_common_cathode_adaa_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_common_cathode_adaa_44k_holds_its_alias_budgets",
        "Circuit<Dk> common cathode x4",
        Antialiasing::Adaa,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_common_cathode_plain_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_common_cathode_plain_48k_holds_its_alias_budgets",
        "Circuit<Dk> common cathode x4",
        Antialiasing::None,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_common_cathode_adaa_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_common_cathode_adaa_48k_holds_its_alias_budgets",
        "Circuit<Dk> common cathode x4",
        Antialiasing::Adaa,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_fuzz_face_plain_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_fuzz_face_plain_44k_holds_its_alias_budgets",
        "Circuit<Dk> fuzz face",
        Antialiasing::None,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_fuzz_face_adaa_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_fuzz_face_adaa_44k_holds_its_alias_budgets",
        "Circuit<Dk> fuzz face",
        Antialiasing::Adaa,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_fuzz_face_plain_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_fuzz_face_plain_48k_holds_its_alias_budgets",
        "Circuit<Dk> fuzz face",
        Antialiasing::None,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_fuzz_face_adaa_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_fuzz_face_adaa_48k_holds_its_alias_budgets",
        "Circuit<Dk> fuzz face",
        Antialiasing::Adaa,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_tube_screamer_plain_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_tube_screamer_plain_44k_holds_its_alias_budgets",
        "Circuit<Dk> tube screamer",
        Antialiasing::None,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_tube_screamer_adaa_44k_holds_its_alias_budgets() {
    check_circuit(
        "dk_tube_screamer_adaa_44k_holds_its_alias_budgets",
        "Circuit<Dk> tube screamer",
        Antialiasing::Adaa,
        44_100.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_tube_screamer_plain_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_tube_screamer_plain_48k_holds_its_alias_budgets",
        "Circuit<Dk> tube screamer",
        Antialiasing::None,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn dk_tube_screamer_adaa_48k_holds_its_alias_budgets() {
    check_circuit(
        "dk_tube_screamer_adaa_48k_holds_its_alias_budgets",
        "Circuit<Dk> tube screamer",
        Antialiasing::Adaa,
        48_000.0,
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn learned_stages_hold_their_alias_budgets() {
    check(
        "learned_stages_hold_their_alias_budgets",
        &learned_rows(),
        measure_learned,
    );
}
