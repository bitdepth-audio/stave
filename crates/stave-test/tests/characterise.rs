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
//! `circuits/`: `STAVE_BLESS=1 cargo test -p stave-test --test
//! characterise plans` finds each knee and settling time on
//! `Circuit<Dk>` and rewrites them; then `scripts/ngspice-simulate.py`
//! simulates them into `spice/<name>.table`.
//!
//! Budgets are the measured error with a margin of two to three — a
//! regression trips them — except where a model fails a characteristic
//! outright; those are recorded at the measured value with the finding
//! beside them (DSP.md R17).

#[allow(dead_code)]
mod circuits;

use circuits::{budgets, model, CIRCUITS};
use stave_test::characterise::kernels::KernelPlan;
use stave_test::characterise::model::{knee, settle_seconds};
use stave_test::characterise::{deck, Characterise, Plan, Tier};

fn bless() -> bool {
    std::env::var_os("STAVE_BLESS").is_some()
}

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
        if bless() {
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
        "stale plans: {stale:?} (STAVE_BLESS=1 cargo test -p stave-test --test characterise \
         plans, then scripts/ngspice-simulate.py)"
    );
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
    budgets(name, Tier::T0, c).run().pinned().assert();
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

/// `Circuit<Wdf>` on every circuit's plan at `Circuit<Dk>`'s T0
/// budgets: the wave digital method (trees under an R-type root, the
/// devices a K-method root) held to ngspice on the whole matrix — both
/// methods discretise by the bilinear transform, so the same budgets hold.
#[test]
fn every_circuit_on_wdf() {
    // WDF solves its devices statically (DSP.md R11): the transistor decks
    // whose cards' charge moves the matrix run as their `*_static` twins.
    // The diode clipper's 4 pF beside its 10 nF moves nothing it measures.
    const CHARGED: [&str; 5] = [
        "fuzz_face",
        "rangemaster",
        "ce_stage",
        "jfet_booster",
        "mosfet_booster",
    ];
    // The classics run on `Circuit<Dk>` only: at their 8–32× grids they
    // would make this the slowest test of the tier.
    for c in CIRCUITS
        .iter()
        .filter(|c| !CHARGED.contains(&c.name) && c.classic.is_none())
    {
        budgets(
            c.name,
            Tier::T0,
            Characterise::ngspice(c.name).tier(Tier::T0).wdf(),
        )
        .named(format!("{}/wdf", c.name))
        .run()
        .assert();
    }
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
