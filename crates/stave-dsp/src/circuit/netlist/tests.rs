use super::expr::{Dual, Tape};
use super::*;
use crate::circuit::devices::triode::koren::Koren;

#[test]
fn values_read_spice_suffixes_and_ignore_units() {
    for (word, x) in [
        ("2.2k", 2.2e3),
        ("1meg", 1e6),
        ("1MEG", 1e6),
        ("20.8333333u", 20.8333333e-6),
        ("250p", 250e-12),
        ("1G", 1e9),
        ("10uF", 10e-6),
        ("1e-3", 1e-3),
        ("2.5e3k", 2.5e6),
        ("3mil", 3.0 * 25.4e-6),
        ("-4", -4.0),
        ("100", 100.0),
    ] {
        let got = spice::value(word).unwrap();
        assert!((got - x).abs() <= 1e-15 * x.abs(), "{word}: {got}");
    }
    assert!(spice::value("k").is_err());
}

const CLIPPER: &str = "* Diode clipper
V1 in 0 SIN(0 1 1k)
R1 in out 2.2k
C1 out 0 10n
D1 out 0 D1N4148
D2 0 out D1N4148
.model D1N4148 D(Is=2.52n N=1.752 Rs=0.568 Cjo=4p M=0.4 tt=20n Bv=100)
.options interp reltol=1e-6
.tran 20.8333333u 10m 0 1u
.control
set wr_singlescale
run
wrdata OUTFILE v(out)
.endc
.end
";

#[test]
fn a_deck_reads_into_elements_models_analyses_and_its_probe() {
    let n = Netlist::parse_spice(CLIPPER).unwrap();
    assert_eq!(n.title, "Diode clipper");
    assert_eq!(n.elements().len(), 5);
    let out = n.node("out").unwrap();
    assert_eq!(n.probe, Some(Probe::node(out)));
    let tran = n.tran.unwrap();
    assert!((tran.step_seconds - 20.8333333e-6).abs() < 1e-18);
    assert!(!tran.uic);
    match &n.element("D2").unwrap().kind {
        ElementKind::Diode {
            anode,
            cathode,
            diode,
        } => {
            assert_eq!((*anode, *cathode), (Node::GROUND, out));
            assert_eq!(diode.saturation_amps, 2.52e-9);
            assert_eq!(diode.emission, 1.752);
            assert_eq!(diode.series_ohms, 0.568);
            // BV given, IBV and NBV at ngspice's defaults.
            let b = diode.breakdown.unwrap();
            assert_eq!((b.volts, b.amps, b.emission), (100.0, 1e-3, 1.752));
        }
        other => panic!("{other:?}"),
    }
    // The card's charge storage is read, so nothing is left unmodelled.
    assert!(n.unmodelled.is_empty(), "{:?}", n.unmodelled);
    let ElementKind::Diode { diode, .. } = n.element("D1").unwrap().kind else {
        panic!()
    };
    assert_eq!(diode.capacitance.zero_bias_farads, 4e-12);
    assert_eq!(diode.capacitance.grading, 0.4);
    assert_eq!(diode.transit_seconds, 20e-9);
    match &n.element("v1").unwrap().kind {
        ElementKind::VoltageSource { source, .. } => {
            assert_eq!(source.dc, 0.0);
            assert!((source.value_at(0.25e-3) - 1.0).abs() < 1e-12);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn sources_take_dc_ac_and_their_transient_functions() {
    let n = Netlist::parse_spice(
        "title
VI i 0 DC 0 AC 1
V2 a 0 DC 2 SIN(0 0.5 1k)
V3 b 0 PWL(0 0 1m 1 2m 1)
I1 c 0 20m
R1 i 0 1
R2 a 0 1
R3 b 0 1
R4 c 0 1
",
    )
    .unwrap();
    let source = |name: &str| match &n.element(name).unwrap().kind {
        ElementKind::VoltageSource { source, .. } | ElementKind::CurrentSource { source, .. } => {
            source.clone()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!((source("vi").dc, source("vi").ac), (0.0, 1.0));
    assert_eq!(source("v2").dc, 2.0);
    assert!((source("v2").value_at(0.25e-3) - 0.5).abs() < 1e-12);
    assert_eq!(source("v3").value_at(0.5e-3), 0.5);
    assert_eq!(source("v3").value_at(5e-3), 1.0);
    assert_eq!(source("i1").value_at(1.0), 20e-3);
}

#[test]
fn a_behavioural_source_reads_params_and_node_voltages() {
    let n = Netlist::parse_spice(
        "* Koren plate law as ngspice spells it
.param mu=100 ex=1.4 kg1=1060 kp=600 kvb=300
BE e1 0 V = {V(p,k)/kp*ln(1+exp(kp*(1/mu+V(g,k)/sqrt(kvb+V(p,k)*V(p,k)))))}
BI p k I = {V(e1) > 0 ? 2*pow(V(e1),ex)/kg1 : 0}
R1 p 0 1
R2 g 0 1
R3 k 0 1
",
    )
    .unwrap();
    let (p, g, k, e1) = (
        n.node("p").unwrap(),
        n.node("g").unwrap(),
        n.node("k").unwrap(),
        n.node("e1").unwrap(),
    );
    let ElementKind::BehaviouralVoltage { expression: be, .. } = &n.element("be").unwrap().kind
    else {
        panic!()
    };
    let ElementKind::BehaviouralCurrent { expression: bi, .. } = &n.element("bi").unwrap().kind
    else {
        panic!()
    };
    // ln(1 + exp(…)) folds to the overflow-free softplus.
    assert!(format!("{be:?}").contains("Softplus"), "{be:?}");
    let (vg, vp, vk) = (-1.5 + 1.2, 180.0 + 1.2, 1.2);
    let volts = |node: Node| match node {
        n if n == p => vp,
        n if n == g => vg,
        n if n == k => vk,
        _ => 0.0,
    };
    let e = be.value(&volts, 0.0);
    let plate = bi.value(&|node| if node == e1 { e } else { 0.0 }, 0.0);
    let koren = Koren::T12AX7.plate(vg - vk, vp - vk).amps;
    assert!((plate - koren).abs() < 1e-12 * koren, "{plate} vs {koren}");
}

#[test]
fn a_tape_carries_exact_slopes_through_every_operation() {
    let mut n = Netlist::new();
    let (a, b) = (n.add_node("a"), n.add_node("b"));
    let mut names = |s: &str| if s == "a" { a } else { b };
    let params = [("k".to_string(), 3.0)];
    let mut scope = expr::Scope {
        params: &params,
        node: &mut names,
    };
    let text = "k*tanh(v(a))*exp(-v(b)/2) + pow(abs(v(a,b)), 1.5) - sqrt(1+v(a)^2)/max(v(b), 0.1) \
                + (v(a) > v(b) ? atan(v(a)) : ln(2+v(b)))";
    let e = Expr::parse(text, &mut scope, 1).unwrap();
    let tape = Tape::compile(&e).unwrap();
    assert_eq!(
        tape.controls(),
        [(a, Node::GROUND), (b, Node::GROUND), (a, b)]
    );
    let mut stack = vec![Dual::default(); tape.depth()];
    for (x, y) in [(0.3, -0.7), (-1.1, 0.4), (2.0, 1.5)] {
        let controls = [x, y, x - y];
        let d = tape.eval(&controls, 0.0, &mut stack);
        let at = |x: f64, y: f64| tape.eval(&[x, y, x - y], 0.0, &mut stack.clone()).value;
        let plain = e.value(
            &|node| {
                if node == a {
                    x
                } else if node == b {
                    y
                } else {
                    0.0
                }
            },
            0.0,
        );
        assert!((d.value - plain).abs() < 1e-12, "{x} {y}");
        // The total derivative in each node voltage, by central differences.
        let h = 1e-6;
        let dx = (at(x + h, y) - at(x - h, y)) / (2.0 * h);
        let dy = (at(x, y + h) - at(x, y - h)) / (2.0 * h);
        assert!(
            (d.slope[0] + d.slope[2] - dx).abs() < 1e-6,
            "{x} {y}: {d:?} {dx}"
        );
        assert!(
            (d.slope[1] - d.slope[2] - dy).abs() < 1e-6,
            "{x} {y}: {d:?} {dy}"
        );
    }
}

#[test]
fn errors_name_the_line_and_the_problem() {
    let unknown = Netlist::parse_spice("t\nD1 a 0 NOPE\nR1 a 0 1\n").unwrap_err();
    assert_eq!(
        unknown,
        NetlistError::UnknownModel {
            line: 2,
            model: "nope".into()
        }
    );
    let subckt = Netlist::parse_spice("t\nR1 a 0 1\nX1 a 0 opamp\n").unwrap_err();
    assert!(
        matches!(subckt, NetlistError::Syntax { line: 3, .. }),
        "{subckt:?}"
    );
    let bad = Netlist::parse_spice("t\nR1 a 0 1k\nB1 a 0 I = {v(a) +* 2}\n").unwrap_err();
    assert!(
        matches!(bad, NetlistError::Syntax { line: 3, .. }),
        "{bad:?}"
    );
    let twice = Netlist::parse_spice("t\nR1 a 0 1\nr1 a 0 2\n").unwrap_err();
    assert_eq!(twice, NetlistError::Duplicate { name: "r1".into() });
}

#[test]
fn continuations_and_comments_join_and_vanish() {
    let n = Netlist::parse_spice(
        "title
* a comment
V1 in 0 PWL(0 0
+ 1m 1) ; inline
R1 in 0 1k
",
    )
    .unwrap();
    match &n.element("v1").unwrap().kind {
        ElementKind::VoltageSource { source, .. } => {
            assert_eq!(source.value_at(1e-3), 1.0)
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn transistors_read_with_their_cards_area_and_geometry() {
    use crate::circuit::devices::{thermal_volts, Polarity};
    let n = Netlist::parse_spice(
        "transistors
Q1 c b e QN 2
Q2 c b e sub QP
J1 d g s JP 0.5
M1 d g s 0 MN W=30u L=10u AD=1p PD=1u
.model QN NPN(IS=1f BF=150 VAF=0 IKF=10m RB=10 CJE=2p XCJC=0.6 TF=1n KF=1e-16)
.model QP PNP(IS=2f)
.model JP PJF(VTO=-2 BETA=1m RD=10)
.model MN NMOS(LEVEL=1 VTO=1 KP=100u LD=1u GAMMA=0.5 CJ=0.5m CGSO=1n CGBO=2n)
.temp 35
.options tnom=35
",
    )
    .unwrap();
    assert_eq!(n.temperature_celsius, Some(35.0));
    match &n.element("q1").unwrap().kind {
        ElementKind::Bjt { bjt, .. } => {
            assert_eq!(bjt.polarity, Polarity::N);
            assert_eq!(bjt.saturation_amps, 2e-15);
            assert_eq!(bjt.forward_knee_amps, 20e-3);
            assert_eq!(bjt.base_ohms, 5.0);
            assert_eq!(bjt.forward_early_volts, f64::INFINITY);
            assert_eq!(bjt.thermal_volts, thermal_volts(35.0));
            // Charge storage: CJE by the area, XCJC and TF as written.
            assert_eq!(bjt.emitter_capacitance.zero_bias_farads, 4e-12);
            assert_eq!(bjt.base_collector_fraction, 0.6);
            assert_eq!(bjt.forward_transit.seconds, 1e-9);
        }
        other => panic!("{other:?}"),
    }
    match &n.element("q2").unwrap().kind {
        ElementKind::Bjt { bjt, .. } => assert_eq!(bjt.polarity, Polarity::P),
        other => panic!("{other:?}"),
    }
    // The substrate node is read, not connected: the card has no CJS.
    assert!(n.node("sub").is_none());
    match &n.element("j1").unwrap().kind {
        ElementKind::Jfet { jfet, .. } => {
            assert_eq!(jfet.polarity, Polarity::P);
            assert_eq!((jfet.beta, jfet.drain_ohms), (0.5e-3, 20.0));
        }
        other => panic!("{other:?}"),
    }
    match &n.element("m1").unwrap().kind {
        ElementKind::Mosfet { mosfet, bulk, .. } => {
            assert_eq!(*bulk, Node::GROUND);
            // KP·W/(L − 2·LD) = 100µ · 30/8.
            assert!((mosfet.beta - 375e-6).abs() < 1e-15, "{}", mosfet.beta);
            assert_eq!(mosfet.body_effect, 0.5);
            // Overlaps by W and Leff = L − 2·LD, the bulk junction CJ·AD.
            assert!((mosfet.gate_source_overlap_farads - 30e-15).abs() < 1e-27);
            assert!((mosfet.gate_bulk_overlap_farads - 16e-15).abs() < 1e-27);
            assert!((mosfet.bulk_drain_capacitance.zero_bias_farads - 0.5e-15).abs() < 1e-27);
            assert_eq!(mosfet.bulk_source_capacitance.zero_bias_farads, 0.0);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(n.unmodelled, ["qn: kf", "m1: pd"]);
}

#[test]
fn what_the_transistors_cannot_solve_is_refused_by_name() {
    let level =
        Netlist::parse_spice("t\nM1 d g 0 0 M3\n.model M3 NMOS(LEVEL=3 VTO=1)\n").unwrap_err();
    assert!(
        matches!(&level, NetlistError::Unsupported { element, .. } if element == "m1"),
        "{level:?}"
    );
    let derived = Netlist::parse_spice("t\nM1 d g 0 0 MX\n.model MX NMOS(TOX=10n)\n").unwrap_err();
    assert!(
        matches!(derived, NetlistError::Unsupported { .. }),
        "{derived:?}"
    );
    let hot = Netlist::parse_spice("t\nR1 a 0 1\n.temp 50\n").unwrap_err();
    assert!(matches!(hot, NetlistError::Unsupported { .. }), "{hot:?}");
    let wrong = Netlist::parse_spice("t\nQ1 c b 0 DD\n.model DD D(IS=1n)\n").unwrap_err();
    assert!(
        matches!(wrong, NetlistError::Syntax { line: 2, .. }),
        "{wrong:?}"
    );
    // An unused card of an unsolvable level is no error.
    assert!(Netlist::parse_spice("t\nR1 a 0 1\n.model M3 NMOS(LEVEL=3)\n").is_ok());
}
