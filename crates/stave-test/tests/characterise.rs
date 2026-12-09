//! T0 of the characterisation matrix (DSP.md R17, "Measurement design"):
//! every circuit with an ngspice deck held to ngspice on C1 (operating
//! point), C2 (the small-signal response, magnitude and phase), C3 (the
//! best linear approximation at −40, 0 and +12 dB re its knee), C4–C6
//! (a tone near 1 kHz at −20, 0 and +12: gain, each harmonic H2–H15 in
//! magnitude and phase, THD+N) and C10 (aliasing), oversampled and at
//! 48 kHz — each with its own budget. T1, the whole grid at 44.1, 48 and
//! 96 kHz too, is `characterise_t1.rs`, run by the references job.
//!
//! The plans (`spice/<name>.plan`) are written here from the circuits in
//! `circuits/`: `STAVE_BLESS=1 cargo test -p stave-test --test it
//! characterise::plans` finds each knee and settling time on
//! `Circuit<Dk>` and rewrites them; then `scripts/ngspice-simulate.py`
//! simulates them into `spice/<name>.table`.
//!
//! Budgets are the measured error with a margin of two to three — a
//! regression trips them — except where a model fails a characteristic
//! outright; those are recorded at the measured value with the finding
//! beside them (DSP.md R17).

use crate::circuits::{self, model, run, CIRCUITS};
use stave_test::characterise::kernels::KernelPlan;
use stave_test::characterise::model::{knee, settle_seconds};
use stave_test::characterise::{deck, Plan, Tier};

/// Every committed plan is the one its circuit's input, knee and
/// settling time give now (so a change to the suite or the plan builder
/// shows as a stale plan); `STAVE_BLESS=1` re-derives knee and settling
/// and rewrites them.
#[test]
fn plans_are_current() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("spice");
    let mut stale = Vec::new();
    for c in CIRCUITS.iter() {
        let path = dir.join(format!("{}.plan", c.name));
        let committed = std::fs::read_to_string(&path).ok();
        let input = (c.input)();
        if stave_measure::budget::blessing() {
            let deck = deck(c.name);
            let settle = c.settle.unwrap_or_else(|| settle_seconds(&deck, &input));
            let plan = if c.supply {
                Plan::supply(c.name, input, settle)
            } else {
                c.plan(input.clone(), knee(&deck, &input, settle), settle)
            };
            std::fs::write(&path, plan.describe()).unwrap();
            println!("{}: wrote {} runs", c.name, plan.runs.len());
            continue;
        }
        let Some(text) = &committed else {
            stale.push(format!("{}: no plan", c.name));
            continue;
        };
        let old = Plan::parse(text).unwrap();
        assert_eq!(
            old.input, input,
            "{}: the plan's input is not the circuit's",
            c.name
        );
        let now = if c.supply {
            Plan::supply(c.name, old.input, old.settle_seconds)
        } else {
            c.plan(old.input, old.knee.unwrap(), old.settle_seconds)
        };
        // Line endings as committed: a Windows checkout may hand back CRLF.
        if text.replace("\r\n", "\n") != now.describe() {
            stale.push(c.name.to_string());
        }
    }
    assert!(
        stale.is_empty(),
        "stale plans: {stale:?} (STAVE_BLESS=1 cargo test -p stave-test --test it \
         characterise::plans, then scripts/ngspice-simulate.py)"
    );
}

/// Every sheet under `budgets/` is a test's: the rate range's, or a
/// case's at a tier, named by a test of that tier (here; T1's in
/// `characterise_t1.rs`). A `.tsv` no test opens holds nothing.
#[test]
fn every_budget_sheet_has_its_test() {
    let root = circuits::budgets();
    let mut files = Vec::new();
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let sheet = path.strip_prefix(&root).unwrap();
                files.push(sheet.to_str().unwrap().replace('\\', "/"));
            }
        }
    }
    assert!(files.len() >= 81, "{} sheets", files.len());
    // A case is named whole, as a word of the source: `jfet_booster` is
    // not `jfet_booster_static`, nor `diode_clipper` `diode_clipper/hand`.
    let names = |source: &'static str, case: &str| {
        source
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '/'))
            .any(|word| word == case)
    };
    let opened = files.iter().filter(|sheet| {
        let case = |tier: &str| sheet.strip_prefix(tier)?.strip_suffix(".tsv");
        *sheet == "rate_range.tsv"
            || case("t0/").is_some_and(|c| names(include_str!("characterise.rs"), c))
            || case("t1/").is_some_and(|c| names(include_str!("characterise_t1.rs"), c))
    });
    if let Err(e) = stave_measure::budget::agree(files.iter(), opened) {
        panic!("{}: no test opens it: {e}", root.display());
    }
}

/// The circuits whose fingerprints keep their nonlinear kernels too (C12,
/// DSP.md M6): drawn on the model catalogue, and held to their R17 tones
/// by `kernels.rs`.
const KERNELS: [&str; 3] = ["common_cathode", "diode_clipper", "tube_screamer"];

/// `name`'s T0 matrix on `Circuit<Dk>`, with its budgets, held to its
/// fingerprint (`fingerprints/<name>.fingerprint`, DSP.md R18).
fn circuit(name: &str) {
    let c = model(name, Tier::T0);
    let c = if KERNELS.contains(&name) {
        c.kernels(KernelPlan::default())
    } else {
        c
    };
    run(name, Tier::T0, c).pinned().assert();
}

#[test]
fn diode_clipper() {
    circuit("diode_clipper");
}

#[test]
fn opamp_clipper() {
    circuit("opamp_clipper");
}

#[test]
fn tube_screamer() {
    circuit("tube_screamer");
}

#[test]
fn common_cathode() {
    circuit("common_cathode");
}

#[test]
fn common_cathode_grid_current() {
    circuit("common_cathode_grid_current");
}

#[test]
fn triode_stage() {
    circuit("triode_stage");
}

#[test]
fn push_pull() {
    circuit("push_pull");
}

#[test]
fn push_pull_pentode() {
    circuit("push_pull_pentode");
}

#[test]
fn power_supply() {
    circuit("power_supply");
}

#[test]
fn fuzz_face() {
    circuit("fuzz_face");
}

#[test]
fn rangemaster() {
    circuit("rangemaster");
}

#[test]
fn ce_stage() {
    circuit("ce_stage");
}

#[test]
fn jfet_booster() {
    circuit("jfet_booster");
}

#[test]
fn mosfet_booster() {
    circuit("mosfet_booster");
}

#[test]
fn ota_vca() {
    circuit("ota_vca");
}

#[test]
fn boss_ce2_filters() {
    circuit("boss_ce2_filters");
}

// The classics (DSP.md R24, R25): each catalogued topology on its deck's
// plan, at the grid its waveform case converges on (16–32× for the
// op-amp circuits: seconds, not the tier's half-second target).

#[test]
fn tube_screamer_ts808() {
    circuit("tube_screamer_ts808");
}

#[test]
fn big_muff_rams_head() {
    circuit("big_muff_rams_head");
}

#[test]
fn proco_rat() {
    circuit("proco_rat");
}

#[test]
fn marshall_jcm800_2203() {
    circuit("marshall_jcm800_2203");
}

#[test]
fn moog_ladder_feedback() {
    circuit("moog_ladder_feedback");
}

#[test]
fn mxr_phase90() {
    circuit("mxr_phase90");
}

#[test]
fn boss_ds1() {
    circuit("boss_ds1");
}

#[test]
fn klon_centaur() {
    circuit("klon_centaur");
}

#[test]
fn mxr_distortion_plus() {
    circuit("mxr_distortion_plus");
}

// Cathode bias and blocking (DSP.md R15): circuits with memory, each
// with its +20 dB burst and recovery (C8) at T0.

#[test]
fn triode_stage_cathode() {
    circuit("triode_stage_cathode");
}

#[test]
fn push_pull_cathode() {
    circuit("push_pull_cathode");
}

#[test]
fn grid_blocking() {
    circuit("grid_blocking");
}

// The transistor decks on their cards' DC part, as before device
// capacitances (DSP.md R11).

#[test]
fn fuzz_face_static() {
    circuit("fuzz_face_static");
}

#[test]
fn rangemaster_static() {
    circuit("rangemaster_static");
}

#[test]
fn ce_stage_static() {
    circuit("ce_stage_static");
}

#[test]
fn jfet_booster_static() {
    circuit("jfet_booster_static");
}

#[test]
fn mosfet_booster_static() {
    circuit("mosfet_booster_static");
}

/// The hand topologies on the same plans: each ships as its own type,
/// so each is held to ngspice directly, not only to `Circuit<Dk>`.
mod hand {
    use super::circuits::hand;
    use stave_test::characterise::Tier;

    #[test]
    fn diode_clipper() {
        hand("diode_clipper/hand", Tier::T0);
    }

    #[test]
    fn opamp_clipper() {
        hand("opamp_clipper/hand", Tier::T0);
    }

    #[test]
    fn common_cathode() {
        hand("common_cathode/hand", Tier::T0);
    }

    #[test]
    fn common_cathode_grid_current() {
        hand("common_cathode_grid_current/hand", Tier::T0);
    }

    #[test]
    fn power_supply() {
        hand("power_supply/hand", Tier::T0);
    }

    /// The tabulated `Triode` under `Bias::Cathode` (DSP.md R15).
    #[test]
    fn triode_stage_cathode() {
        hand("triode_stage_cathode/hand", Tier::T0);
    }

    /// `PushPull` under `Bias::Cathode` (DSP.md R15).
    #[test]
    fn push_pull_cathode() {
        hand("push_pull_cathode/hand", Tier::T0);
    }
}
