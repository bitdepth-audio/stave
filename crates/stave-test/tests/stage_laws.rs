//! Laws every stage keeps, proved over the whole library
//! (`library/mod.rs`) instead of case by case:
//!
//! - **Block is tick.** `process` over blocks of any sizes gives, bit for
//!   bit, what `tick` gives a sample at a time (`Stage::process`'s
//!   contract). Two fresh stages agreeing also shows the stage is
//!   deterministic.
//! - **Reset is fresh.** After `reset`, whatever came before — a second of
//!   signal, NaN, either infinity — a stage answers as one just prepared
//!   does, bit for bit. So a stage's state is what `prepare` and `reset`
//!   set and nothing else, and a poisoned stage is one `reset` from sound.
//!
//! An entry in [`EXEMPT`] is a stage that breaks a law by design, with
//! the reason; an exemption that no longer fails is itself a failure.

#[allow(dead_code)]
mod library;

use std::panic::{catch_unwind, AssertUnwindSafe};

use library::{library, Entry};

const RATE: f32 = 48_000.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Law {
    BlockIsTick,
    ResetIsFresh,
}

/// `(entry name, law, why it does not hold)`.
const EXEMPT: &[(&str, Law, &str)] = &[
    (
        "Radiator (horn, tremolo)",
        Law::ResetIsFresh,
        "reset keeps the rotor's speed: a motor does not stop for a transport restart",
    ),
    (
        "OptoCompressor (VTL5C3)",
        Law::ResetIsFresh,
        "reset keeps the vactrol's light history, which a real cell holds for hours",
    ),
];

/// The entry's working drive: noise at its hot level about its bias.
fn drive(entry: &Entry, n: usize, mut state: u32) -> Vec<f32> {
    (0..n)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            entry.bias + entry.hot * ((state >> 8) as f32 / (1u32 << 23) as f32 - 1.0)
        })
        .collect()
}

/// Block lengths from 1 to 192 that sum to `total`.
fn ragged(total: usize, mut state: u32) -> Vec<usize> {
    let mut out = Vec::new();
    let mut left = total;
    while left > 0 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let b = (1 + (state >> 20) as usize % 192).min(left);
        out.push(b);
        left -= b;
    }
    out
}

/// The first sample where `a` and `b` differ in their bits.
fn first_difference(a: &[f32], b: &[f32]) -> Option<String> {
    a.iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits())
        .map(|i| format!("sample {i}: {} against {}", a[i], b[i]))
}

/// The laws `entry` breaks, each with where.
fn broken(entry: &Entry) -> Vec<(Law, String)> {
    let n = if entry.heavy { 1_024 } else { 4_096 };
    let input = drive(entry, n, 0xBEEF);
    let mut out = Vec::new();

    let mut fresh = (entry.build)();
    fresh.stage().prepare(RATE);
    let ticked: Vec<f32> = input.iter().map(|&x| fresh.stage().tick(x)).collect();

    let mut blocks = (entry.build)();
    blocks.stage().prepare(RATE);
    let mut processed = input.clone();
    let mut at = 0;
    for len in ragged(n, 0xF00D) {
        blocks.stage().process(&mut processed[at..at + len]);
        at += len;
    }
    if let Some(d) = first_difference(&ticked, &processed) {
        out.push((Law::BlockIsTick, d));
    }

    let mut used = (entry.build)();
    used.stage().prepare(RATE);
    for (i, &x) in drive(entry, n, 0xCAFE).iter().enumerate() {
        let x = match i % 97 {
            13 => f32::NAN,
            41 => f32::INFINITY,
            71 => f32::NEG_INFINITY,
            _ => x,
        };
        let _ = used.stage().tick(x);
    }
    used.stage().reset();
    let again: Vec<f32> = input.iter().map(|&x| used.stage().tick(x)).collect();
    if let Some(d) = first_difference(&ticked, &again) {
        out.push((Law::ResetIsFresh, d));
    }
    out
}

#[test]
fn every_stage_keeps_the_laws() {
    let entries = library();
    let threads = stave_test::threads().max(1);
    let results: Vec<Result<Vec<(Law, String)>, String>> = std::thread::scope(|scope| {
        let chunk = entries.len().div_ceil(threads).max(1);
        let workers: Vec<_> = entries
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|e| {
                            catch_unwind(AssertUnwindSafe(|| broken(e))).map_err(|p| {
                                p.downcast_ref::<String>()
                                    .cloned()
                                    .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_string()))
                                    .unwrap_or_else(|| "a panic".into())
                            })
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("worker"))
            .collect()
    });

    let exempt = |name: &str, law: Law| EXEMPT.iter().any(|&(n, l, _)| n == name && l == law);
    let mut failures = Vec::new();
    for (e, r) in entries.iter().zip(&results) {
        match r {
            Err(p) => failures.push(format!("{} / {}: panicked: {p}", e.family, e.name)),
            Ok(laws) => {
                for (law, at) in laws {
                    if !exempt(&e.name, *law) {
                        failures.push(format!("{} / {}: {law:?}: {at}", e.family, e.name));
                    }
                }
                for &(name, law, _) in EXEMPT {
                    if name == e.name && !laws.iter().any(|(l, _)| *l == law) {
                        failures.push(format!("{name}: exempt from {law:?} but keeps it"));
                    }
                }
            }
        }
    }
    for f in &failures {
        println!("  FAIL {f}");
    }
    assert!(
        failures.is_empty(),
        "{} broken laws over {} stages (above)",
        failures.len(),
        entries.len()
    );
}
