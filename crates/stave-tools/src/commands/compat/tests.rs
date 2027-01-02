//! The host pass's parts on a catalog stage, through the registry.

use serde_json::{json, Value};

use super::case::{Automation, Budget, Case, Point};
use super::null;
use crate::command::{Cancel, CommandError, Context, Outcome, Status};
use crate::target::Workspace;

fn run(id: &str, input: Value) -> Result<Outcome, CommandError> {
    let mut ws = Workspace::default();
    let mut sink = |_: &crate::command::Progress| {};
    crate::registry().run(
        id,
        input,
        &mut Context::new(&mut ws, &mut sink, Cancel::default()),
    )
}

fn scratch(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("stave-compat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name).display().to_string()
}

fn case_of(target: &str, extra: Value, name: &str) -> (String, Case) {
    let out = scratch(name);
    let mut input = json!({ "target": target, "out": out });
    input
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let o = run("compat.case", input).unwrap();
    let case: Case = serde_json::from_value(o.data["case"].clone()).unwrap();
    assert_eq!(
        super::read_case(out.as_ref()).unwrap(),
        case,
        "the file holds the case exactly"
    );
    (out, case)
}

/// A short case (a fifth of a second) so the comparisons stay quick in a debug build.
fn shorten(path: &str, case: &mut Case) {
    case.seconds = 0.2;
    case.tail_seconds = 0.05;
    let end = case.stimulus_frames();
    if let Some(a) = &mut case.automation {
        a.points.retain(|p| p.frame < end);
        let (first, last) = (a.points[0].value, a.points[a.points.len() - 1].value);
        // A visible ramp over the short span.
        let n = a.points.len() as f64;
        for (i, p) in a.points.iter_mut().enumerate() {
            p.value = first + (last - first) * i as f64 / n;
        }
    }
    std::fs::write(path, serde_json::to_string(case).unwrap()).unwrap();
}

fn wav(path: &str) -> Vec<Vec<f32>> {
    stave_host::wav::read(path.as_ref()).unwrap().channels
}

#[test]
fn a_case_automates_the_named_param_held_per_block() {
    let (_, plain) = case_of("stage:filter/peak", json!({}), "plain.case.json");
    assert_eq!(
        plain.automation, None,
        "a stage's params are not automatable"
    );
    let (_, case) = case_of(
        "stage:filter/peak",
        json!({ "param": "hz" }),
        "peak.case.json",
    );
    assert_eq!(
        (case.sample_rate, case.block, case.seconds),
        (48_000.0, 512, 4.0)
    );
    assert!(
        case.stimulus.is_some() && case.notes.is_empty(),
        "an effect"
    );
    assert_eq!(case.budget, Budget::Strict { peak_dbfs: -90.0 });
    let a = case.automation.as_ref().expect("the named param");
    assert_eq!(a.param, "hz");
    assert_eq!(
        a.points.len(),
        375,
        "one point per block of the 4 s stimulus"
    );
    assert!(a
        .points
        .iter()
        .enumerate()
        .all(|(i, p)| p.frame == 512 * i as u64));
    assert!(a.points.iter().all(|p| (0.0..=1.0).contains(&p.normalized)));
    let (first, last) = (a.points[0], a.points[374]);
    let rising = last.normalized > first.normalized;
    assert!(
        a.points
            .windows(2)
            .all(|w| (w[1].normalized >= w[0].normalized) == rising
                || w[1].normalized == w[0].normalized),
        "the normalized position follows the ramp one way"
    );
    assert_ne!(first.value, last.value, "it moves");
    assert_ne!(
        first.normalized, last.normalized,
        "its normalized position moves with it"
    );

    let (_, named) = case_of(
        "stage:filter/peak",
        json!({ "param": "db", "budget": "relative:-50" }),
        "peak-db.case.json",
    );
    assert_eq!(named.automation.unwrap().param, "db");
    assert_eq!(named.budget, Budget::Relative { residual_db: -50.0 });
    for bad in [json!({ "param": "nope" }), json!({ "budget": "loose" })] {
        let mut input = json!({ "target": "stage:filter/peak", "out": scratch("bad.json") });
        input
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert!(run("compat.case", input).is_err(), "{bad}");
    }
    assert!(
        matches!(
            run(
                "compat.case",
                json!({ "target": "stage:filter/peak;db=3", "out": scratch("x.json") })
            ),
            Err(CommandError::Usage(_))
        ),
        "a case plays the default state"
    );
}

#[test]
fn the_reference_is_reproducible_and_nulls_against_itself() {
    let (path, mut case) = case_of(
        "stage:filter/peak",
        json!({ "param": "db" }),
        "ref.case.json",
    );
    shorten(&path, &mut case);
    let (a, b, stim) = (
        scratch("ref-a.wav"),
        scratch("ref-b.wav"),
        scratch("stimulus.wav"),
    );
    for out in [&a, &b] {
        let o = run(
            "compat.reference",
            json!({ "target": "stage:filter/peak", "case": path, "out": out, "stimulus": stim }),
        )
        .unwrap();
        assert_eq!(o.data["frames"], case.frames());
        assert_eq!(o.data["warnings"], json!([]));
    }
    assert_eq!(
        wav(&a),
        wav(&b),
        "a fresh instance plays the case the same every time"
    );
    assert_eq!(
        wav(&stim),
        case.input(),
        "the stimulus written is the one played"
    );

    let o = run(
        "compat.compare",
        json!({ "reference": a, "bounce": b, "case": path, "out": scratch("diff.json") }),
    )
    .unwrap();
    assert_eq!(o.status, Status::Ok, "{}", o.text);
    assert_eq!(
        (
            o.data["offset"].clone(),
            o.data["residual_peak_dbfs"].clone()
        ),
        (json!(0), json!(-200.0))
    );
}

#[test]
fn the_automation_reaches_the_plugin() {
    let (path, mut case) = case_of(
        "stage:filter/peak",
        json!({ "param": "db" }),
        "auto.case.json",
    );
    shorten(&path, &mut case);
    let mut opened = stave_host::opened::Opened::open(
        "stage:filter/peak".as_ref(),
        super::config(48_000.0, 512).unwrap(),
    )
    .unwrap();
    let moved = super::play(opened.instance(), &case, case.input());
    let mut still = case.clone();
    still.automation = None;
    let mut opened = stave_host::opened::Opened::open(
        "stage:filter/peak".as_ref(),
        super::config(48_000.0, 512).unwrap(),
    )
    .unwrap();
    let held = super::play(opened.instance(), &still, still.input());
    let d = null::compare(&case, &held, &moved);
    assert!(
        !d.pass && d.residual_db > -40.0,
        "the ramp changes the output: {d:?}"
    );
}

fn tiny_case(budget: Budget, latency: u32) -> Case {
    Case {
        schema: super::case::SCHEMA,
        plugin: "test".into(),
        sample_rate: 48_000.0,
        block: 64,
        inputs: 1,
        outputs: 2,
        latency,
        seconds: 0.02,
        tail_seconds: 0.01,
        stimulus: None,
        notes: Vec::new(),
        automation: None,
        budget,
    }
}

fn tone(frames: usize) -> Vec<Vec<f32>> {
    (0..2)
        .map(|c| {
            (0..frames)
                .map(|i| (0.37 * i as f32 + c as f32).sin() * 0.5)
                .collect()
        })
        .collect()
}

#[test]
fn a_bounce_is_aligned_by_the_latency_and_a_block_either_side() {
    let case = tiny_case(Budget::default(), 100);
    let reference = tone(case.frames() as usize);
    // A host that compensates 137 frames bounces the output that much early.
    let early: Vec<Vec<f32>> = reference.iter().map(|c| c[137..].to_vec()).collect();
    let d = null::compare(&case, &reference, &early);
    assert!(d.pass, "{d:?}");
    assert_eq!(d.offset, 137);
    assert_eq!(
        d.warnings.len(),
        1,
        "an offset off the reported latency is noted"
    );

    // Outside latency ± block: no alignment nulls it.
    let far: Vec<Vec<f32>> = reference.iter().map(|c| c[300..].to_vec()).collect();
    let mut long = far.clone();
    for c in &mut long {
        c.resize(case.stimulus_frames() as usize, 0.0);
    }
    assert!(!null::compare(&case, &reference, &long).pass);
}

#[test]
fn the_budget_decides_and_the_residual_is_evidence() {
    let reference = tone(1440);
    let mut bounce = reference.clone();
    bounce[1][500] += 1e-3; // −60 dBFS at one sample
    let strict = null::compare(&tiny_case(Budget::default(), 0), &reference, &bounce);
    assert!(!strict.pass);
    assert!(
        (strict.residual_peak_dbfs + 60.0).abs() < 0.01,
        "{strict:?}"
    );
    assert_eq!((strict.peak_channel, strict.peak_frame), (1, 500));
    assert!(
        strict.reasons[0].contains("over the -90 dBFS budget"),
        "{:?}",
        strict.reasons
    );

    let relative = null::compare(
        &tiny_case(Budget::Relative { residual_db: -60.0 }, 0),
        &reference,
        &bounce,
    );
    assert!(
        relative.pass,
        "one sample is far under the signal: {relative:?}"
    );

    let ex = null::excerpt(&reference, &bounce, &strict, 100);
    assert_eq!(ex.len(), 100);
    assert!((ex[50] - 1e-3).abs() < 1e-6 && ex.iter().filter(|&&s| s != 0.0).count() == 1);
}

#[test]
fn a_bounce_that_does_not_match_fails_with_its_reason() {
    let case = tiny_case(Budget::default(), 0);
    let reference = tone(case.frames() as usize);
    let cases: [(Vec<Vec<f32>>, &str); 3] = [
        (vec![reference[0].clone()], "channels"),
        (
            reference.iter().map(|c| c[..100].to_vec()).collect(),
            "shorter",
        ),
        (vec![vec![f32::NAN; 1440], reference[1].clone()], "NaN"),
    ];
    for (bounce, says) in cases {
        let d = null::compare(&case, &reference, &bounce);
        assert!(
            !d.pass && d.reasons.iter().any(|r| r.contains(says)),
            "{says}: {:?}",
            d.reasons
        );
    }
    // A plugin that makes NaN in stave-host too: the reference says so,
    // and the residual against it is not measured (it would read silent).
    let mut broken = reference.clone();
    broken[1][700] = f32::NAN;
    let d = null::compare(&case, &broken, &reference);
    assert!(
        !d.pass
            && d.reasons
                .iter()
                .any(|r| r.contains("the reference has 1 NaN")),
        "{:?}",
        d.reasons
    );
    let silent = vec![vec![0.0; 1440]; 2];
    let d = null::compare(&case, &silent, &silent);
    assert!(d.pass && d.warnings[0].contains("silent"), "{d:?}");
}

#[test]
fn budgets_and_ramps_read_as_written() {
    assert_eq!(
        Budget::parse("strict").unwrap(),
        Budget::Strict { peak_dbfs: -90.0 }
    );
    assert_eq!(
        Budget::parse("strict:-80").unwrap(),
        Budget::Strict { peak_dbfs: -80.0 }
    );
    assert_eq!(
        Budget::parse("relative").unwrap(),
        Budget::Relative { residual_db: -60.0 }
    );
    assert!(Budget::parse("relative:x").is_err() && Budget::parse("near").is_err());
    let point = |frame, value| Point {
        frame,
        value,
        normalized: value,
    };
    let a = Automation {
        param: "x".into(),
        id: 1,
        points: vec![point(0, 0.0), point(512, 0.5)],
    };
    assert_eq!(
        (
            a.value_at(0),
            a.value_at(511),
            a.value_at(512),
            a.value_at(9999)
        ),
        (Some(0.0), Some(0.0), Some(0.5), Some(0.5))
    );
    assert_eq!(
        serde_json::to_value(Budget::default()).unwrap(),
        json!({ "null": "strict", "peak_dbfs": -90.0 })
    );
}

#[test]
fn an_instrument_case_plays_notes_and_no_stimulus() {
    let notes = super::case::notes(4.0);
    assert_eq!(notes.len(), 5);
    assert!(notes.iter().all(|n| n.off_s > n.on_s && n.off_s <= 4.0));
    // A DAW plays the notes as MIDI, velocity k/127: the reference must
    // play the same velocities, or no instrument nulls in any host.
    for n in &notes {
        let k = (n.velocity * 127.0).round();
        assert_eq!(
            n.velocity,
            k / 127.0,
            "key {} velocity {}",
            n.key,
            n.velocity
        );
        assert!((1.0..=127.0).contains(&k));
    }
    let mut case = tiny_case(Budget::default(), 0);
    case.inputs = 0;
    assert!(case.input().is_empty());
}

#[test]
fn the_automated_param_is_the_first_a_host_can_move_continuously() {
    use stave_host::param::{Param, ParamFlags, ParamId};
    let param = |name: &str, f: fn(&mut Param)| {
        let mut p = Param {
            id: ParamId(0),
            name: name.into(),
            group: String::new(),
            unit: String::new(),
            min: 0.0,
            max: 1.0,
            default: 0.0,
            value: 0.0,
            normalized: 0.0,
            step_count: 0,
            step_names: Vec::new(),
            flags: ParamFlags::default(),
            read_only: false,
            program: false,
        };
        f(&mut p);
        p
    };
    let params = [
        param("meter", |p| p.read_only = true),
        param("program", |p| p.program = true),
        param("bypass", |p| p.flags.bypass = true),
        param("fixed", |p| p.flags.non_automatable = true),
        param("secret", |p| p.flags.hidden = true),
        param("mode", |p| p.step_count = 3),
        param("pinned", |p| p.max = p.min),
        param("drive", |_| {}),
        param("tone", |_| {}),
    ];
    assert_eq!(
        super::case::automatable(&params).map(|p| p.name.as_str()),
        Some("drive")
    );
    assert!(super::case::automatable(&params[..7]).is_none());
}

#[test]
fn a_ramp_survives_a_host_saving_its_envelope() {
    // REAPER saves an envelope point in 8 decimals and a VST3 or a
    // FloatParam holds it in an f32: each point must read back equal, or
    // a feedback plugin (Smear) grows the lost bit into a failed null.
    for (param, name) in [("hz", "grid-hz.case.json"), ("db", "grid-db.case.json")] {
        let (_, case) = case_of("stage:filter/peak", json!({ "param": param }), name);
        let a = case.automation.unwrap();
        for p in &a.points {
            let saved: f64 = format!("{:.8}", p.value).parse().unwrap();
            assert_eq!(saved, p.value, "{param} at {}: 8 decimals", p.frame);
            assert_eq!(
                f64::from(p.value as f32),
                p.value,
                "{param} at {}: f32",
                p.frame
            );
        }
        let distinct = a
            .points
            .windows(2)
            .filter(|w| w[0].value != w[1].value)
            .count();
        assert!(distinct > 16, "{param} still ramps: {distinct} steps");
    }
}
