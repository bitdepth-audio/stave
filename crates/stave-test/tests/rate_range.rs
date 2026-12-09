//! DSP.md R6: the whole library across the rates a host may pick, one
//! sweep over every catalogued stage (`stave_test::library`: the stave-host
//! catalog and its reference models, the circuits — hand topologies and
//! every deck and classic on `Circuit<Dk>` — learned, physical, effects
//! and primitives).
//!
//! - **Robust**, 8 kHz to 768 kHz: prepared at the rate, each stage takes
//!   silence (its rest input), a hot 1 kHz sine, DC and an impulse, a
//!   reset between: no panic, every sample finite, never subnormal, and
//!   inside the entry's bound; nothing allocates after `prepare`, in
//!   blocks, across a reset, or ticked a sample at a time (a counting
//!   allocator, armed per thread). A learned model's rate
//!   policy refusing a rate is an expected refusal — it must say so
//!   (`rate_mismatch`) and output silence — not a failure.
//! - **Invariant**, 44.1 to 192 kHz: the same response as at 48 kHz
//!   within the entry's budget ([`RULES`]): small-signal gain at 100
//!   Hz, 1 kHz and 5 kHz and the level-dependent harmonic (the stronger
//!   of the 2nd and 3rd under a hot 200 Hz sine, floored at −100 dBc) for
//!   a time-invariant stage; the output level of a multisine for a
//!   time-varying one; the energy out for a short pulse for a resonant
//!   or reverberant one; level and zero-crossing rate for a generator;
//!   level alone for a random process (`library::Measure`).
//!
//! T0 (every run, about 30 s on three cores unoptimised): robustness at
//! 8, 44.1 and 768 kHz, and invariance at 44.1 kHz for every entry but
//! the heavy netlists (the costliest decks, the reference models). T1 (`cargo test -p stave-test --test
//! rate_range -- --ignored`, deep.yml's rate-range job, about eleven
//! minutes): robustness at fifteen rates from 8 to 768 kHz and
//! invariance at 44.1, 48, 88.2, 96, 176.4 and 192 kHz. Both read the
//! same signals over the same seconds, so a budget derived from T1's
//! spread holds T0's. Entries run on `stave_test::threads()`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use stave_measure::budget::{self, cell, decimals, decimals_up, hold, Rule, Sheet};
use stave_measure::level::db;
use stave_measure::spectrum::goertzel;
use stave_test::library::{library, Entry, Measure};

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            COUNT.with(|c| c.set(c.get() + 1));
        }
    });
}

// SAFETY: every method forwards to `System` with the caller's arguments,
// unchanged; counting touches only thread-local cells.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's contract for `alloc`, passed through.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` via `alloc`/`realloc` above.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller's contract for `realloc`, passed through.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Allocations `f` made on this thread, and what it returned.
fn allocations_in<T>(f: impl FnOnce() -> T) -> (usize, T) {
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    let out = f();
    ARMED.with(|a| a.set(false));
    (COUNT.with(Cell::get), out)
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Tier {
    T0,
    T1,
}

const T0_ROBUST: [f32; 3] = [8_000.0, 44_100.0, 768_000.0];
const T1_ROBUST: [f32; 15] = [
    8_000.0, 11_025.0, 16_000.0, 22_050.0, 32_000.0, 44_100.0, 48_000.0, 88_200.0, 96_000.0,
    176_400.0, 192_000.0, 352_800.0, 384_000.0, 705_600.0, 768_000.0,
];
/// The reference rate the others are held to.
const REFERENCE: f32 = 48_000.0;
const T0_INVARIANT: [f32; 1] = [44_100.0];
const T1_INVARIANT: [f32; 5] = [44_100.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0];

/// Seconds of each robustness stimulus.
const ROBUST_SECONDS: f64 = 0.025;
/// Seconds before an invariance capture (the slowest settling stage
/// here, a 20 Hz coupler or a compressor's release, is well inside), and
/// the captures: a response's (whole cycles of 5 Hz multiples) and a
/// level's or generator's (whole cycles of the slowest modulation that
/// matters, a rotor's).
const WARM_SECONDS: f64 = 0.5;
const RESPONSE_SECONDS: f64 = 0.2;
const LEVEL_SECONDS: f64 = 1.0;
const BLOCK: usize = 64;
/// Samples ticked one at a time under the allocation count, after the
/// blocks: a broadband pattern at the stimuli's level.
const TICKED: usize = 4_096;

/// What one rate did to one entry.
#[derive(Default)]
struct Robust {
    refused: bool,
    failures: Vec<String>,
}

/// Prepare `entry` at `rate` and run the four stimuli through it.
fn robust(entry: &Entry, rate: f32) -> Robust {
    let mut subject = (entry.build)();
    subject.stage().prepare(rate);
    let mut out = Robust::default();
    // A refusal is the policy's (`refuses`): the model must report the
    // mismatch, and output silence.
    let expected = (entry.refuses)(rate);
    if expected && subject.refusal().is_none() {
        out.failures.push(format!(
            "its policy refuses {rate} Hz, but it reports no rate mismatch"
        ));
    }
    out.refused = expected;
    let n = ((f64::from(rate) * ROBUST_SECONDS) as usize).max(4 * BLOCK);
    let mut block = vec![0.0f32; BLOCK];
    // Worst |y|, non-finite and subnormal counts per stimulus.
    let mut stats = [(0.0f32, 0usize, 0usize, 0.0f32); 4];
    // Twice the entry's hot level (a generator, which ignores its
    // input, takes full scale).
    let (bias, hot) = (
        entry.bias,
        if entry.hot > 0.0 {
            2.0 * entry.hot
        } else {
            1.0
        },
    );
    let input = |stimulus: usize, i: usize| -> f32 {
        bias + match stimulus {
            0 => 0.0,
            1 => hot * (std::f64::consts::TAU * 1_000.0 * i as f64 / f64::from(rate)).sin() as f32,
            2 => hot,
            _ => {
                if i == 0 {
                    hot
                } else {
                    0.0
                }
            }
        }
    };
    let (allocations, ()) = allocations_in(|| {
        for (stimulus, s) in stats.iter_mut().enumerate() {
            if stimulus > 0 {
                subject.stage().reset();
            }
            for start in (0..n).step_by(BLOCK) {
                for (j, x) in block.iter_mut().enumerate() {
                    *x = input(stimulus, start + j);
                }
                subject.stage().process(&mut block);
                for &y in &block {
                    if !y.is_finite() {
                        s.1 += 1;
                    } else {
                        s.0 = s.0.max(y.abs());
                        if y.is_subnormal() {
                            s.2 += 1;
                        }
                    }
                }
            }
        }
        // A sample at a time, the path a block override does not take.
        subject.stage().reset();
        for i in 0..TICKED {
            let x = bias + hot * (((i * 37) % 101) as f32 / 50.0 - 1.0);
            std::hint::black_box(subject.stage().tick(x));
        }
    });
    if allocations > 0 {
        out.failures.push(format!(
            "{allocations} allocations after prepare at {rate} Hz"
        ));
    }
    for (stimulus, (peak, nonfinite, subnormal, _)) in stats.iter().enumerate() {
        let what = ["silence", "hot sine", "DC", "impulse"][stimulus];
        if *nonfinite > 0 {
            out.failures.push(format!(
                "{nonfinite} non-finite samples under {what} at {rate} Hz"
            ));
        }
        if *subnormal > 0 {
            out.failures.push(format!(
                "{subnormal} subnormal samples under {what} at {rate} Hz"
            ));
        }
        if *peak > entry.bound {
            out.failures.push(format!(
                "peak {peak:e} past its bound {:e} under {what} at {rate} Hz",
                entry.bound
            ));
        }
        if out.refused && *peak != 0.0 {
            out.failures.push(format!(
                "refused {rate} Hz, yet output {peak:e} under {what}"
            ));
        }
    }
    out
}

/// One rate's reading of an entry (dB, dBc, Hz).
#[derive(Clone, Debug, Default)]
struct Reading {
    gains: Vec<f64>,
    harmonic: f64,
    level: f64,
    crossings: f64,
}

const PROBES: [f64; 3] = [100.0, 1_000.0, 5_000.0];
/// A level's multisine: 64 tones from 50 Hz to 10 kHz, log-spaced on
/// whole hertz (whole cycles in the second captured), dense enough that
/// a reverb's or a comb's peaks and notches average out.
fn multisine() -> Vec<f64> {
    (0..64)
        .map(|k| (50.0 * 200f64.powf(f64::from(k) / 63.0)).round())
        .collect()
}
const HOT_HZ: f64 = 200.0;

/// Run a fresh prepared `entry` at `rate` on `input(t)` for the warm-up
/// and `seconds` more; the capture after the warm-up.
fn capture(entry: &Entry, rate: f32, seconds: f64, input: impl Fn(f64) -> f64) -> Vec<f32> {
    let mut subject = (entry.build)();
    let stage = subject.stage();
    stage.prepare(rate);
    let warm = (WARM_SECONDS * f64::from(rate)).round() as usize;
    let n = (seconds * f64::from(rate)).round() as usize;
    let mut buf: Vec<f32> = (0..warm + n)
        .map(|i| entry.bias + input(i as f64 / f64::from(rate)) as f32)
        .collect();
    for block in buf.chunks_mut(BLOCK) {
        stage.process(block);
    }
    // Every reading floors its level: a sample that is not a number
    // would read as silence.
    assert!(
        buf.iter().all(|v| v.is_finite()),
        "a non-finite sample at {rate} Hz"
    );
    buf.split_off(warm)
}

fn rms_db(x: &[f32]) -> f64 {
    let mean = x.iter().map(|&v| f64::from(v)).sum::<f64>() / x.len() as f64;
    let power = x
        .iter()
        .map(|&v| (f64::from(v) - mean).powi(2))
        .sum::<f64>()
        / x.len() as f64;
    10.0 * power.max(1e-30).log10()
}

fn read(entry: &Entry, rate: f32) -> Reading {
    let r = f64::from(rate);
    let tau = std::f64::consts::TAU;
    let small = f64::from(entry.small);
    match entry.measure {
        Measure::Response => {
            let y = capture(entry, rate, RESPONSE_SECONDS, |t| {
                PROBES.iter().map(|f| small * (tau * f * t).sin()).sum()
            });
            let gains = PROBES
                .iter()
                .map(|f| db(goertzel(&y, f / r) / small))
                .collect();
            let hot = f64::from(entry.hot);
            let y = capture(entry, rate, RESPONSE_SECONDS, |t| {
                hot * (tau * HOT_HZ * t).sin()
            });
            let fundamental = goertzel(&y, HOT_HZ / r).max(1e-30);
            let harmonic = [2.0, 3.0]
                .iter()
                .map(|k| db(goertzel(&y, k * HOT_HZ / r) / fundamental))
                .fold(-100.0f64, f64::max);
            Reading {
                gains,
                harmonic,
                ..Reading::default()
            }
        }
        Measure::Level => {
            let tones = multisine();
            // Each tone at an eighth of `small`'s power: the sum as loud as
            // eight tones at `small`.
            let a = small / 8.0f64.sqrt();
            let x = |t: f64| {
                tones
                    .iter()
                    .enumerate()
                    .map(|(k, f)| a * (tau * f * t + k as f64).sin())
                    .sum::<f64>()
            };
            let y = capture(entry, rate, LEVEL_SECONDS, x);
            let input: Vec<f32> = (0..y.len()).map(|i| x(i as f64 / r) as f32).collect();
            Reading {
                level: rms_db(&y) - rms_db(&input),
                ..Reading::default()
            }
        }
        Measure::Energy => {
            // σ = 50 µs: a band to about 8 kHz, the same pulse at every
            // rate, 5 ms after the warm-up.
            let (centre, sigma) = (WARM_SECONDS + 0.005, 50e-6);
            let pulse =
                |t: f64| 0.5 * f64::from(entry.hot) * (-0.5 * ((t - centre) / sigma).powi(2)).exp();
            let y = capture(entry, rate, LEVEL_SECONDS, pulse);
            let warm = (WARM_SECONDS * r).round();
            let energy =
                |v: &mut dyn Iterator<Item = f64>| v.map(|x| x * x).sum::<f64>().max(1e-300);
            let input = energy(&mut (0..y.len()).map(|i| pulse((warm + i as f64) / r)));
            let output = energy(&mut y.iter().map(|&v| f64::from(v) - f64::from(entry.bias)));
            Reading {
                level: 10.0 * (output / input).log10(),
                ..Reading::default()
            }
        }
        Measure::Random => Reading {
            level: rms_db(&capture(entry, rate, LEVEL_SECONDS, |_| 0.0)),
            ..Reading::default()
        },
        Measure::Generator => {
            let y = capture(entry, rate, LEVEL_SECONDS, |_| 0.0);
            let mean = y.iter().map(|&v| f64::from(v)).sum::<f64>() / y.len() as f64;
            let flips = y
                .windows(2)
                .filter(|w| (f64::from(w[0]) >= mean) != (f64::from(w[1]) >= mean))
                .count();
            Reading {
                level: rms_db(&y),
                crossings: flips as f64 / LEVEL_SECONDS / 2.0,
                ..Reading::default()
            }
        }
    }
}

/// How far an entry's readings strayed from 48 kHz over some rates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Spread {
    /// dB: the largest small-signal gain change (or level change, for a
    /// level or generator reading).
    response: f64,
    /// dB: the largest change of the level-dependent harmonic.
    harmonic: f64,
    /// Fraction: the largest change of a generator's crossing rate.
    pitch: f64,
}

fn spread(reference: &Reading, readings: &[Reading]) -> Spread {
    // The widest change, not a number if any reading's is; none of no
    // readings.
    let widest = |changes: Vec<f64>| budget::worst(changes).unwrap_or(0.0);
    Spread {
        response: widest(
            readings
                .iter()
                .flat_map(|r| {
                    r.gains
                        .iter()
                        .zip(&reference.gains)
                        .map(|(a, b)| (a - b).abs())
                        .chain([(r.level - reference.level).abs()])
                })
                .collect(),
        ),
        harmonic: widest(
            readings
                .iter()
                .map(|r| (r.harmonic - reference.harmonic).abs())
                .collect(),
        ),
        // A pitch is read where it crosses often enough to count.
        pitch: if reference.crossings >= 20.0 {
            widest(
                readings
                    .iter()
                    .map(|r| (r.crossings / reference.crossings - 1.0).abs())
                    .collect(),
            )
        } else {
            0.0
        },
    }
}

/// How each of an entry's spreads becomes its budget
/// (`stave_measure::budget`; the sheet is `budgets/rate_range.tsv`, a
/// row `name, response dB, harmonic dB, pitch`: T1's spread, the widest
/// reading): the recorded value plus half again, and at least 0.05 dB
/// more (response), 1 dB more (harmonic) or 0.5 % more (pitch), as the
/// decimal one would type. The T1 run prints each spread beside its
/// budget, and under `STAVE_BLESS=1` records a new entry's and the ones
/// that tightened; `STAVE_RATE_DETAIL` prints each rate's reading.
///
/// What the larger ones are (all measured, none a failure):
/// - circuits at 1×, against 48 kHz at 44.1: the bilinear transform's
///   warping of their highest poles (JCM800 2203 2.8 dB at 100 Hz, its
///   bright cap; DS-1 1.7; the ladders and the 904-A ~1; the power
///   supply's 5 kHz ripple filter 1.3) — R12's shipping-rate error, which
///   oversampling removes;
/// - the BLT-designed filters' stopbands at 5 kHz (LR4 1 dB, SVF, the
///   Sallen-Key and Korg-35 0.6, Formants 0.9) and ADAA's half-sample
///   average at 5 kHz (tanh curve, triode, TS808 ~0.45);
/// - floors: a harmonic near −100 dBc moves by tens of dB on nothing (the
///   true-peak limiter's 25.7, the BBD's 18);
/// - random processes (OU 2.6, Wiener 3.3 dB): one realisation a rate.
const RULES: [Rule; 3] = [
    Rule {
        round: |db| decimals_up(db, 3),
        budget: |db| decimals((1.5 * db).max(db + 0.05), 4),
    },
    Rule {
        round: |db| decimals_up(db, 2),
        budget: |db| decimals((1.5 * db).max(db + 1.0), 3),
    },
    Rule {
        round: |fraction| decimals_up(fraction, 4),
        budget: |fraction| decimals((1.5 * fraction).max(fraction + 0.005), 5),
    },
];

fn sheet_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("budgets/rate_range.tsv")
}

fn sheet() -> Sheet {
    let path = sheet_path();
    Sheet::parse(
        &std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
}

/// Run `job` over every entry on the test's threads; panics caught and
/// returned as failures, in library order. The slowest entries are
/// printed (where the run's time goes).
fn each<T: Send>(entries: &[Entry], job: impl Fn(&Entry) -> T + Sync) -> Vec<Result<T, String>> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<T, String>>>> =
        Mutex::new((0..entries.len()).map(|_| None).collect());
    let seconds: Mutex<Vec<(f64, usize)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..stave_test::threads().min(entries.len()).max(1) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(entry) = entries.get(i) else { break };
                let started = std::time::Instant::now();
                let r = catch_unwind(AssertUnwindSafe(|| job(entry))).map_err(|p| {
                    ARMED.with(|a| a.set(false));
                    p.downcast_ref::<String>()
                        .cloned()
                        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default()
                });
                seconds
                    .lock()
                    .unwrap()
                    .push((started.elapsed().as_secs_f64(), i));
                results.lock().unwrap()[i] = Some(r);
            });
        }
    });
    let mut seconds = seconds.into_inner().unwrap();
    seconds.sort_by(|a, b| b.0.total_cmp(&a.0));
    let slowest: Vec<String> = seconds
        .iter()
        .take(6)
        .map(|&(t, i)| format!("{} {t:.1} s", entries[i].name))
        .collect();
    println!("  slowest: {}", slowest.join(", "));
    results
        .into_inner()
        .unwrap()
        .into_iter()
        .map(Option::unwrap)
        .collect()
}

fn robustness(rates: &[f32]) {
    let entries = library();
    let started = std::time::Instant::now();
    let results = each(&entries, |e| {
        rates.iter().map(|&r| robust(e, r)).collect::<Vec<_>>()
    });
    let mut failures = Vec::new();
    let mut refusals = Vec::new();
    for (e, r) in entries.iter().zip(results) {
        match r {
            Err(p) => failures.push(format!("{} / {}: panicked: {p}", e.family, e.name)),
            Ok(runs) => {
                for (rate, run) in rates.iter().zip(runs) {
                    if run.refused {
                        refusals.push(format!("{} @ {rate}", e.name));
                    }
                    failures.extend(
                        run.failures
                            .into_iter()
                            .map(|f| format!("{} / {}: {f}", e.family, e.name)),
                    );
                }
            }
        }
    }
    println!(
        "  {} stages × {} rates in {:.1} s; expected refusals (rate policy): {}",
        entries.len(),
        rates.len(),
        started.elapsed().as_secs_f64(),
        if refusals.is_empty() {
            "none".into()
        } else {
            refusals.join(", ")
        }
    );
    for f in &failures {
        println!("  FAIL {f}");
    }
    assert!(
        failures.is_empty(),
        "{} robustness failures (above)",
        failures.len()
    );
}

fn invariance(rates: &[f32], tier: Tier) {
    // STAVE_RATE_DETAIL=<part of a name>[|<another>…]: only the stages it names, each
    // rate's reading printed.
    let detail = std::env::var("STAVE_RATE_DETAIL")
        .ok()
        .filter(|d| !d.is_empty());
    let entries: Vec<Entry> = library()
        .into_iter()
        .filter(|e| {
            detail
                .as_ref()
                .is_none_or(|d| d.split('|').any(|p| e.name.contains(p)))
        })
        .filter(|e| tier == Tier::T1 || !e.heavy)
        .collect();
    let started = std::time::Instant::now();
    let results = each(&entries, |e| {
        if std::iter::once(REFERENCE)
            .chain(rates.iter().copied())
            .any(e.refuses)
        {
            return None;
        }
        let reference = read(e, REFERENCE);
        let readings: Vec<Reading> = rates.iter().map(|&r| read(e, r)).collect();
        if detail.is_some() {
            for (rate, r) in std::iter::once(&REFERENCE)
                .chain(rates)
                .zip(std::iter::once(&reference).chain(&readings))
            {
                println!("  {} @ {rate}: {r:?}", e.name);
            }
        }
        Some((spread(&reference, &readings), reference))
    });
    let mut failures = Vec::new();
    let mut sheet = sheet();
    let committed = sheet.clone();
    println!(
        "  {:<12} {:<44} {:>9} {:>9} {:>8}   budget",
        "family", "stage", "response", "harmonic", "pitch"
    );
    for (e, r) in entries.iter().zip(results) {
        let (s, reference) = match r {
            Err(p) => {
                failures.push(format!("{}: panicked: {p}", e.name));
                continue;
            }
            Ok(None) => {
                println!(
                    "  {:<12} {:<44} refuses rates other than its own (rate policy)",
                    e.family, e.name
                );
                continue;
            }
            Ok(Some(x)) => x,
        };
        // Only T1's spread (every rate) is a record.
        let bless = tier == Tier::T1 && budget::blessing();
        if bless && !sheet.rows().any(|row| row[0] == e.name) {
            sheet.push(vec![e.name.clone(), "?".into(), "?".into(), "?".into()]);
        }
        let Some(row) = sheet.rows_mut().find(|row| row[0] == e.name) else {
            failures.push(format!(
                "{}: no budget (STAVE_BLESS=1 at T1 records it)",
                e.name
            ));
            continue;
        };
        assert_eq!(
            row.len(),
            4,
            "{}: not `name, response, harmonic, pitch`",
            e.name
        );
        let mut budgets = Vec::new();
        for ((text, measured), rule) in row[1..]
            .iter_mut()
            .zip([s.response, s.harmonic, s.pitch])
            .zip(RULES)
        {
            let mut cell = cell(text).unwrap_or_else(|err| panic!("{}: {err}", e.name));
            match hold(&mut cell, measured, rule, bless) {
                Ok(budget) => budgets.push(format!("{budget:.4}")),
                Err(err) => {
                    budgets.push("OVER".into());
                    failures.push(format!("{}: spread {err}", e.name));
                }
            }
            *text = budget::text(cell);
        }
        println!(
            "  {:<12} {:<44} {:>9.3} {:>9.2} {:>8.4}   {} (48 kHz harmonic {:.1} dBc)",
            e.family,
            e.name,
            s.response,
            s.harmonic,
            s.pitch,
            budgets.join(" / "),
            reference.harmonic,
        );
    }
    if sheet != committed {
        std::fs::write(sheet_path(), sheet.to_string()).unwrap();
    }
    println!(
        "  {} stages × {} rates in {:.1} s",
        entries.len(),
        rates.len() + 1,
        started.elapsed().as_secs_f64()
    );
    for f in &failures {
        println!("  FAIL {f}");
    }
    assert!(
        failures.is_empty(),
        "{} invariance failures (above)",
        failures.len()
    );
}

#[test]
#[cfg_attr(miri, ignore)]
fn every_stage_is_robust_at_t0_rates() {
    robustness(&T0_ROBUST);
}

#[test]
#[cfg_attr(miri, ignore)]
fn every_stage_is_rate_invariant_at_t0_rates() {
    invariance(&T0_INVARIANT, Tier::T0);
}

#[test]
#[ignore = "T1: deep.yml's rate-range job runs it"]
fn every_stage_is_robust_from_8_to_768_khz() {
    robustness(&T1_ROBUST);
}

#[test]
#[ignore = "T1: deep.yml's rate-range job runs it"]
fn every_stage_is_rate_invariant_from_44_1_to_192_khz() {
    invariance(&T1_INVARIANT, Tier::T1);
}

/// A reading that is not a number at one rate spreads as not a number,
/// which no budget holds.
#[test]
fn a_reading_that_is_not_a_number_fails_its_budget() {
    let reference = Reading {
        gains: vec![0.0; 3],
        crossings: 440.0,
        ..Reading::default()
    };
    let lost = [
        Reading {
            gains: vec![0.0, f64::NAN, 0.0],
            ..reference.clone()
        },
        Reading {
            level: f64::NAN,
            ..reference.clone()
        },
        Reading {
            harmonic: f64::NAN,
            ..reference.clone()
        },
        Reading {
            crossings: f64::NAN,
            ..reference.clone()
        },
    ];
    for (i, reading) in lost.into_iter().enumerate() {
        // Between two good readings: neither neighbour hides it.
        let s = spread(&reference, &[reference.clone(), reading, reference.clone()]);
        let spreads = [s.response, s.harmonic, s.pitch];
        let which = [0, 0, 1, 2][i];
        assert!(spreads[which].is_nan(), "{s:?}");
        let mut zero = cell("0").unwrap();
        assert!(hold(&mut zero, spreads[which], RULES[which], false).is_err());
    }
    assert_eq!(
        spread(&reference, std::slice::from_ref(&reference)),
        Spread::default()
    );
    assert_eq!(spread(&reference, &[]), Spread::default());
}

/// Every entry has a budget and every budget an entry: a stage added to
/// the library lands with its measured budget.
#[test]
fn budgets_and_library_agree() {
    let entries = library();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    let mut seen = std::collections::HashSet::new();
    for n in &names {
        assert!(seen.insert(*n), "{n} is in the library twice");
    }
    for row in sheet().rows() {
        let name = row[0].as_str();
        assert!(names.contains(&name), "budget for {name}, no such stage");
    }
}
