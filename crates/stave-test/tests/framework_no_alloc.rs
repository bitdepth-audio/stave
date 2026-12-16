//! FRAMEWORK no-alloc checks: the primitives themselves under the
//! guard. Project process-loop checks are COLOCATED (each plugin's
//! tests/no_alloc.rs) on the shared stave_test::no_alloc harness.

// assert_no_alloc compiles its guard out of release builds.
#![cfg(debug_assertions)]

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use stave_dsp::RcClipperConfig;

#[global_allocator]
static A: AllocDisabler = AllocDisabler;

/// Canary: the guard must actually fire — a check that cannot fail is
/// not a check. The AllocDisabler ABORTS (SIGABRT) rather than
/// unwinding, so this cannot be #[should_panic]; run it manually:
/// `cargo test -p stave-test --test framework_no_alloc -- --ignored` and expect
/// the process to abort with "memory allocation of 3 bytes failed"
/// (verified 2026-07-04 — it does).
#[test]
#[ignore = "aborts by design; run manually to verify the guard"]
fn the_guard_itself_works() {
    assert_no_alloc(|| {
        let v = std::hint::black_box(vec![1u8, 2, 3]);
        assert_eq!(v.len(), 3);
    });
}

/// The structural no-alloc check, at the framework level:
/// the swap primitive ITSELF, hammered directly under the guard —
/// engage in both directions every iteration, zero allocations. Any
/// future project using SwapPoint inherits this proof.
#[test]
fn swap_point_engage_never_allocates() {
    use stave_dsp::{Chain, CurveStage, NonlinearRc, StageKind, SwapPoint};

    // Build OUTSIDE the guard (tables allocate at construction).
    let mut ch = Chain::<2>::new();
    let id = ch
        .push(StageKind::Curve(CurveStage::from_fn(
            -12.0,
            12.0,
            0.0,
            |x| x.tanh(),
        )))
        .unwrap();
    use stave_dsp::Stage as _;
    ch.prepare(192_000.0);
    let mut sp = SwapPoint::parking(StageKind::Rc(NonlinearRc::ts_feedback_clipper(
        &RcClipperConfig {
            tau_ms: 3.0,
            threshold: 0.5,
            hardness: 4.0,
        },
        1.2,
    )));
    assert_no_alloc(|| {
        for i in 0..10_000 {
            let want: fn(&StageKind) -> bool = if i % 2 == 0 {
                |s| matches!(s, StageKind::Rc(_))
            } else {
                |s| matches!(s, StageKind::Curve(_))
            };
            assert!(sp.engage(&mut ch, id, want));
            let _ = ch.tick(0.5);
        }
    });
}

/// Sixteen stereo pads, each a sine on its own aux output and in the main
/// mix: a drum rack's shape. The harness's aux output lists live on the
/// stack, so the process loop stays allocation free at the widest.
mod pads {
    use stave::prelude::*;

    const fn pad(name: &'static str) -> Aux {
        Aux {
            name,
            channels: Channels::Stereo,
        }
    }

    pub struct Pads {
        phase: f32,
    }

    impl Plugin for Pads {
        const INFO: Info = Info {
            id: "com.stave.test.no-alloc-pads",
            name: "Pads",
            vendor: "stave tests",
            ..Info::INSTRUMENT
        };
        const LAYOUTS: &'static [Layout] = &[Layout {
            aux_out: &[
                pad("1"),
                pad("2"),
                pad("3"),
                pad("4"),
                pad("5"),
                pad("6"),
                pad("7"),
                pad("8"),
                pad("9"),
                pad("10"),
                pad("11"),
                pad("12"),
                pad("13"),
                pad("14"),
                pad("15"),
                pad("16"),
            ],
            ..Layout::INSTRUMENT
        }];
        type Params = NoParams;
        fn new(_: &Arc<NoParams>, _: &Telemetry) -> Self {
            Pads { phase: 0.0 }
        }
        fn process(&mut self, block: &mut Block<'_>) {
            let phase = &mut self.phase;
            block.lanes::<2>().run(|frame| {
                *phase = (*phase + 0.01) % core::f32::consts::TAU;
                let mut mix = 0.0;
                for bus in 0..16 {
                    let y = (*phase * (bus + 1) as f32).sin() / 16.0;
                    frame.write_aux(bus, 0, y);
                    frame.write_aux(bus, 1, y);
                    mix += y;
                }
                frame.write(0, mix);
                frame.write(1, mix);
            });
        }
    }
}

#[test]
fn a_plugin_writing_sixteen_aux_outputs_never_allocates() {
    stave_test::no_alloc::check_no_alloc::<pads::Pads>(
        "pads",
        &stave_test::no_alloc::NoAllocConfig::default(),
    );
}
