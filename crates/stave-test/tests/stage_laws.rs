//! Laws every stage keeps, proved over the whole library
//! (`stave_test::library`) instead of case by case:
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
//! - **The tail covers the ring.** After one sample at its working level
//!   over its rest input, a stage's output is back within −120 dB of its
//!   rest inside the tail it reports (`Tail::None` is no samples; a
//!   stage that ignores its input reports `Tail::Infinite`).
//! - **The tail is tight.** A reported tail is no more than four times
//!   the measured ring and 64 samples: a bound, not a guess.
//! - **The latency is the peak.** A stage that reports latency answers a
//!   small impulse with its peak that many samples later. (One that
//!   reports none may still delay — a delay line's delay is its effect —
//!   so nothing is read from it.)
//!
//! An entry in [`EXEMPT`] is a stage that breaks a law by design, with
//! the reason, or by a known defect, the reason saying so; an exemption
//! that no longer fails is itself a failure.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use stave_dsp::Tail;
use stave_measure::latency::impulse_latency;
use stave_test::library::{library, Entry};

const RATE: f32 = 48_000.0;
/// The level a tail is read down to, against the impulse: −120 dB,
/// `Tail`'s own floor.
const FLOOR: f64 = 1e-6;
/// The most samples read past a reported tail (a second), and over a
/// tail in all (ten).
const PAST: usize = 48_000;
const LONGEST: usize = 480_000;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Law {
    BlockIsTick,
    ResetIsFresh,
    TailCovers,
    TailIsTight,
    LatencyIsThePeak,
}

const DK_TAIL: &str = "defect: Circuit<Dk> estimates its tail by 512 power iterations on the \
    linearised state matrix, and the estimate is not the output's ring: short for a deck whose \
    slow poles lie close together, long where the slowest pole does not reach the output";
const ADAA_MEMORY: &str = "defect: it reports no tail, yet its first-order antiderivative \
    antialiasing carries one sample of the input over";
const SERIES_BOUND: &str = "its tail is its sections' tails in series (`Tail::then`), each from \
    full level: an upper bound, since they decay together";
const TAPE_BOUND: &str = "its tail is a round bound: twice its latency and 4,096 samples";
const FIRST_FRAME: &str = "an impulse on the first sample after `prepare` falls where the first \
    frame's window is zero, so it is never analysed";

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
    ("Circuit<Dk> fuzz face", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> CE stage", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> Big Muff", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> TS-808", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> ProCo RAT", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> Boss DS-1", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> JCM800 2203", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> Klon Centaur", Law::TailCovers, DK_TAIL),
    ("circuit/ts808", Law::TailCovers, DK_TAIL),
    ("circuit/klon_centaur", Law::TailCovers, DK_TAIL),
    ("circuit/boss_ds1", Law::TailCovers, DK_TAIL),
    ("circuit/proco_rat", Law::TailCovers, DK_TAIL),
    ("circuit/big_muff", Law::TailCovers, DK_TAIL),
    ("circuit/fuzz_face", Law::TailCovers, DK_TAIL),
    ("circuit/jcm800_2203", Law::TailCovers, DK_TAIL),
    ("circuit/moog_904a", Law::TailCovers, DK_TAIL),
    ("Circuit<Dk> diode clipper", Law::TailIsTight, DK_TAIL),
    ("Circuit<Dk> MXR Phase 90", Law::TailIsTight, DK_TAIL),
    ("PushPull (EL34)", Law::TailCovers, ADAA_MEMORY),
    ("Triode (behavioural)", Law::TailCovers, ADAA_MEMORY),
    ("CurveStage (tanh)", Law::TailCovers, ADAA_MEMORY),
    (
        "filter/ladder",
        Law::TailCovers,
        "defect: at zero resonance its four poles coincide and ring longer than the one pole's \
         decay it reports",
    ),
    (
        "Chirp (100 sections)",
        Law::TailCovers,
        "defect: its estimate (the peak group delay, then twice one section's ring) is 3 % \
         short of the cascade's ring",
    ),
    (
        "Tube (clarinet, reed, blown)",
        Law::TailCovers,
        "its tail is the bore's ring with the valve shut; blown, as here, it sounds for as long \
         as the breath lasts",
    ),
    (
        "circuit/common_cathode",
        Law::TailIsTight,
        "its tail is the bypass capacitor's Rk·Ck, an upper bound: the tube's feedback shortens \
         the recovery",
    ),
    ("Crossover (LR8, 4 bands)", Law::TailIsTight, SERIES_BOUND),
    (
        "Multiband (LR8, compressors)",
        Law::TailIsTight,
        SERIES_BOUND,
    ),
    ("SubOctave", Law::TailIsTight, SERIES_BOUND),
    (
        "Hilbert",
        Law::TailIsTight,
        "its tail is its slowest allpass section's pole from full level: an upper bound for the \
         cascade",
    ),
    ("tape/chowdhury", Law::TailIsTight, TAPE_BOUND),
    ("Chowdhury tape (TC-260)", Law::TailIsTight, TAPE_BOUND),
    ("PhaseVocoder +7 st (Prusa)", Law::TailIsTight, FIRST_FRAME),
    (
        "PhaseVocoder +7 st (Laroche-Dolson)",
        Law::TailIsTight,
        FIRST_FRAME,
    ),
    (
        "PhaseVocoder +7 st (Prusa)",
        Law::LatencyIsThePeak,
        FIRST_FRAME,
    ),
    (
        "PhaseVocoder +7 st (Laroche-Dolson)",
        Law::LatencyIsThePeak,
        FIRST_FRAME,
    ),
    (
        "Digital delay (SP-1200 word)",
        Law::LatencyIsThePeak,
        "a delay line: the impulse arrives its 0.3 s later, past the converters' latency it \
         reports",
    ),
    (
        "Flutter (Akai 4000D)",
        Law::LatencyIsThePeak,
        "its delay swings about the reported centre with the transport's wow and flutter",
    ),
    (
        "Oversampled 2x (SmoothSat, minimum)",
        Law::LatencyIsThePeak,
        "minimum-phase filters have no single arrival: it reports their delay at low \
         frequencies, and the impulse response peaks a sample later",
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

/// `entry`'s response to one sample of `amplitude` over its rest input,
/// per unit of it: what it puts out, less what it puts out at rest.
fn impulse_response(entry: &Entry, amplitude: f32, n: usize) -> Vec<f64> {
    let (mut rest, mut hit) = ((entry.build)(), (entry.build)());
    rest.stage().prepare(RATE);
    hit.stage().prepare(RATE);
    (0..n)
        .map(|i| {
            let x = entry.bias + if i == 0 { amplitude } else { 0.0 };
            let y = f64::from(hit.stage().tick(x)) - f64::from(rest.stage().tick(entry.bias));
            y / f64::from(amplitude)
        })
        .collect()
}

/// What `entry` reports of itself against its impulse response.
fn reports(entry: &Entry, out: &mut Vec<(Law, String)>) {
    let mut subject = (entry.build)();
    subject.stage().prepare(RATE);
    let (tail, latency) = (subject.stage().tail(), subject.stage().latency() as usize);
    drop(subject);
    if entry.hot == 0.0 {
        // A generator: no input to stop, so nothing to measure.
        if tail != Tail::Infinite {
            out.push((
                Law::TailCovers,
                format!("its output ignores its input and never stops; it reports {tail:?}"),
            ));
        }
        return;
    }
    let reported = match tail {
        Tail::None => Some(0),
        Tail::Samples(n) => Some(n as usize),
        Tail::Infinite => None,
    };
    if let Some(reported) = reported {
        let n = (reported + (3 * reported + 64).min(PAST)).min(LONGEST);
        let h = impulse_response(entry, entry.hot, n);
        let rang = h.iter().rposition(|v| v.abs() > FLOOR).unwrap_or(0);
        if rang > reported {
            let more = if rang + 1 == n { " or more" } else { "" };
            out.push((
                Law::TailCovers,
                format!("rang {rang} samples{more}, past its reported {tail:?}"),
            ));
        }
        if rang + 64 < reported / 4 {
            out.push((
                Law::TailIsTight,
                format!("reports {reported} samples for a {rang}-sample ring"),
            ));
        }
    }
    if latency > 0 {
        let h: Vec<f32> = impulse_response(entry, entry.small, latency + 4_096)
            .into_iter()
            .map(|v| v as f32)
            .collect();
        match impulse_latency(&h) {
            Some(l) if l.peak == latency => {}
            Some(l) => out.push((
                Law::LatencyIsThePeak,
                format!(
                    "reports {latency} samples, its impulse response peaks at {}",
                    l.peak
                ),
            )),
            None => out.push((
                Law::LatencyIsThePeak,
                format!("reports {latency} samples, and an impulse brings nothing out"),
            )),
        }
    }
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
    reports(entry, &mut out);
    out
}

#[test]
fn every_stage_keeps_the_laws() {
    let entries = library();
    // Each thread takes the next entry: the long tails sit together in
    // the list, and a share of it apiece would leave one thread with them.
    let next = AtomicUsize::new(0);
    let done = Mutex::new((0..entries.len()).map(|_| None).collect::<Vec<_>>());
    std::thread::scope(|scope| {
        for _ in 0..stave_test::threads().max(1) {
            scope.spawn(|| {
                while let Some((i, e)) = Some(next.fetch_add(1, Ordering::Relaxed))
                    .and_then(|i| Some((i, entries.get(i)?)))
                {
                    let r = catch_unwind(AssertUnwindSafe(|| broken(e))).map_err(|p| {
                        p.downcast_ref::<String>()
                            .cloned()
                            .or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_string()))
                            .unwrap_or_else(|| "a panic".into())
                    });
                    done.lock().unwrap()[i] = Some(r);
                }
            });
        }
    });
    let results: Vec<Result<Vec<(Law, String)>, String>> = done
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.expect("every entry ran"))
        .collect();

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
