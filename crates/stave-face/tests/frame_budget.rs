//! Main-thread frame-pacing, zero-framebuffer-allocation and CPU budget
//! gates for `stave-face` + `stave-raster` (P0 `ctrl:message/m-ac441dae`).
//!
//! 1. Live tap/animation updates (meters, scopes, spectrums) are capped to
//!    `Face::live_hz` (default 30 Hz) even under a 120 Hz display vsync
//!    clock, with zero heap allocations on skipped vsyncs, while direct
//!    parameter and pointer gestures bypass the 30 Hz cap and paint on the
//!    very next vsync.
//! 2. A full `1140 × 650` pt (2280 × 1300 px at 2× Retina — Contour-scale)
//!    face with a wide animated multi-curve + gradient-filled spectrum
//!    reuses its `Canvas` and pooled `Mask` coverage buffers across frames
//!    (zero medium/large allocations) and stays within a strict per-frame
//!    main-thread time budget.

use std::sync::Arc;
use std::time::{Duration, Instant};

use stave_alloc_count::{bytes_in, Counting, Threads};
use stave_core::params::{AnyParam, FloatParam, ParamId, Params, Range};
use stave_core::telemetry::Tap;
use stave_core::{GestureSink, PluginController, Telemetry};
use stave_face::prelude::*;
use stave_face::{leaf, Damage, Part, Runtime, DEFAULT_LIVE_HZ};
use stave_raster::{BoxText, Canvas};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const LEVEL_TAP: TapId = TapId::new("level");

/// This thread's CPU time so far: a frame's cost without the time the
/// thread was preempted, which on a shared gate machine is most of what
/// a wall-clock timing varies by.
#[cfg(unix)]
fn thread_cpu_time() -> Duration {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid out-pointer; the clock exists on every unix
    // the framework builds for.
    let failed = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) } != 0;
    assert!(!failed, "CLOCK_THREAD_CPUTIME_ID unavailable");
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// Wall time elsewhere (Windows' thread times advance in 15.6 ms
/// ticks): pessimistic, never optimistic.
#[cfg(not(unix))]
fn thread_cpu_time() -> Duration {
    static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed()
}

struct Table {
    gain: FloatParam,
    freq: FloatParam,
}

impl Params for Table {
    fn count(&self) -> usize {
        2
    }
    fn by_index(&self, i: usize) -> Option<&dyn AnyParam> {
        [&self.gain as &dyn AnyParam, &self.freq].get(i).copied()
    }
}

struct Sink;
impl GestureSink for Sink {
    fn begin(&self, _: ParamId) {}
    fn perform(&self, _: ParamId, _: f64) {}
    fn end(&self, _: ParamId) {}
}

struct BlankPlate;
impl Part for BlankPlate {}

/// A Contour-scale (`1050 × 320` pt = `2100 × 640` px at 2× Retina) live
/// spectrum display that strokes pre/post curves and fills a translucent
/// linear-gradient spectrum envelope + dynamic EQ band range every frame.
struct LiveSpectrum {
    freq: Bind,
    tap: TapId,
}

impl Part for LiveSpectrum {
    fn reads(&self) -> Reads {
        Reads::params(&[self.freq]).and_taps(&[self.tap])
    }

    fn animating(&self, _f: &Frame<'_>) -> bool {
        true
    }

    fn bake(&self, r: Rect, b: &mut stave_face::part::Bake<'_>) {
        b.scene.solid(
            Path::rect(pt(r.x, r.y), r.w, r.h),
            Color::rgba(0.05, 0.06, 0.07, 1.0),
        );
    }

    fn paint(&self, r: Rect, f: &Frame<'_>, scene: &mut Scene) {
        let phase = f.time * 4.0 + f.controller.tap(self.tap);
        let center_norm = f.controller.normalized(self.freq.id);
        let bins = 96usize;
        let mut fill = Path::new().move_to(pt(r.x, r.y + r.h));
        let mut pre = Path::new();
        let mut post = Path::new();
        for k in 0..=bins {
            let u = k as f64 / bins as f64;
            let x = r.x + u * r.w;
            let bell = (-((u - center_norm) * 7.0).powi(2)).exp();
            let pre_y = r.y + r.h * (0.58 - 0.18 * (u * 14.0 + phase).sin());
            let post_y = (pre_y - r.h * 0.22 * bell).clamp(r.y + 8.0, r.y + r.h - 8.0);
            fill = fill.line_to(pt(x, post_y));
            pre = if k == 0 {
                pre.move_to(pt(x, pre_y))
            } else {
                pre.line_to(pt(x, pre_y))
            };
            post = if k == 0 {
                post.move_to(pt(x, post_y))
            } else {
                post.line_to(pt(x, post_y))
            };
        }
        fill = fill.line_to(pt(r.x + r.w, r.y + r.h)).close();

        scene.clipped(Path::rect(pt(r.x, r.y), r.w, r.h), |s| {
            s.fill(
                fill,
                Brush::Linear {
                    from: pt(r.x, r.y),
                    to: pt(r.x, r.y + r.h),
                    stops: vec![
                        (0.0, Color::rgba(0.92, 0.58, 0.22, 0.34)),
                        (1.0, Color::rgba(0.92, 0.58, 0.22, 0.02)),
                    ],
                },
            );
            let band_x = r.x + (center_norm * r.w - 70.0).clamp(0.0, r.w - 140.0);
            s.solid(
                Path::rect(pt(band_x, r.y + r.h * 0.25), 140.0, r.h * 0.5),
                Color::rgba(0.35, 0.72, 0.95, 0.12),
            );
            s.stroke(
                pre,
                Stroke::round(Color::rgba(0.55, 0.58, 0.64, 0.45), 1.25),
            );
            s.stroke(
                post,
                Stroke::round(Color::rgba(0.98, 0.72, 0.30, 0.92), 1.8),
            );
        });
    }
}

fn build_rig(live_hz: Option<f64>) -> (Runtime, Arc<Table>, Tap, PluginController) {
    let table = Arc::new(Table {
        gain: FloatParam::new(ParamId(1), "Gain", Range::linear(0.0, 1.0)).default(0.5),
        freq: FloatParam::new(ParamId(2), "Freq", Range::linear(0.0, 1.0)).default(0.5),
    });
    let telemetry = Telemetry::new();
    let tap = Tap::register(&telemetry, LEVEL_TAP);
    let root = column(vec![
        row(vec![
            Knob::new(table.gain.bind()).node(),
            leaf(BlankPlate, 900.0, 80.0),
        ])
        .gap(16.0),
        leaf(
            LiveSpectrum {
                freq: table.freq.bind(),
                tap: LEVEL_TAP,
            },
            1050.0,
            320.0,
        ),
        leaf(BlankPlate, 1140.0, 180.0),
    ])
    .gap(20.0);
    let mut face = Face::new(Theme::graphite(), root);
    if let Some(hz) = live_hz {
        face = face.with_live_hz(hz);
    }
    let rt = Runtime::new(face, &BoxText);
    let controller =
        PluginController::new(table.clone(), telemetry, Vec::new().into(), Box::new(Sink));
    (rt, table, tap, controller)
}

#[test]
fn live_damage_is_paced_to_default_30_hz_while_params_are_immediate() {
    let (mut rt, table, tap, controller) = build_rig(None);
    assert_eq!(rt.live_hz(), DEFAULT_LIVE_HZ);
    let mut canvas = Canvas::new(0, 0);

    // Initial full paint at t = 0.
    assert_eq!(
        rt.update(&controller, 1.0, 0.0, &mut canvas, &mut BoxText),
        Damage::Full
    );

    // Simulate 1 second of a 120 Hz ProMotion display while telemetry taps
    // and `animating()` advance every single tick (120 ticks).
    let mut live_paints = 0usize;
    for frame in 1..=120 {
        let t = frame as f64 / 120.0;
        tap.set(t);
        let (allocs, bytes, dmg) = bytes_in(Threads::Calling, || {
            rt.update(&controller, 1.0, t, &mut canvas, &mut BoxText)
        });
        match dmg {
            Damage::None => {
                assert_eq!(
                    (allocs, bytes),
                    (0, 0),
                    "skipped vsync {frame} must allocate 0 bytes"
                );
            }
            Damage::Parts(ref parts) => {
                assert_eq!(parts.len(), 1, "only the spectrum patch repaints");
                live_paints += 1;
            }
            Damage::Full => panic!("unexpected full repaint on steady-state live tick"),
        }
    }
    assert!(
        (29..=31).contains(&live_paints),
        "expected ~30 Hz live repaints over 120 vsyncs, got {live_paints}"
    );

    // A direct parameter edit 8.3 ms (1 vsync at 120 Hz) after a live paint
    // bypasses the 30 Hz gate and repaints ONLY the touched knob immediately.
    table.gain.set_normalized(0.8);
    tap.set(99.0);
    let immediate = rt.update(
        &controller,
        1.0,
        1.0 + 1.0 / 120.0,
        &mut canvas,
        &mut BoxText,
    );
    match immediate {
        Damage::Parts(parts) => {
            assert_eq!(parts.len(), 1, "only the moved knob repaints mid-interval");
            assert!(
                parts[0].w < 250.0,
                "the 1050 pt spectrum stayed deferred until its 30 Hz slot: {:?}",
                parts[0]
            );
        }
        other => panic!("expected immediate partial knob damage, got {other:?}"),
    }

    // Custom lower face rate (15 Hz) is honoured as well.
    let (mut rt15, _, tap15, ctrl15) = build_rig(Some(15.0));
    let mut c15 = Canvas::new(0, 0);
    rt15.update(&ctrl15, 1.0, 0.0, &mut c15, &mut BoxText);
    let mut paints15 = 0usize;
    for frame in 1..=120 {
        let t = frame as f64 / 120.0;
        tap15.set(t);
        if !matches!(
            rt15.update(&ctrl15, 1.0, t, &mut c15, &mut BoxText),
            Damage::None
        ) {
            paints15 += 1;
        }
    }
    assert!(
        (14..=16).contains(&paints15),
        "expected ~15 Hz live repaints, got {paints15}"
    );
}

#[test]
fn steady_state_retina_spectrum_allocates_zero_mask_or_canvas_buffers_and_meets_frame_budget() {
    let (mut rt, _, tap, controller) = build_rig(None);
    let mut canvas = Canvas::new(0, 0);

    // Frame 0 + Frame 1 warm the static bake, canvas and thread-local
    // raster mask buffers at 2× Retina (`~2280 × 1240` px).
    rt.update(&controller, 2.0, 0.0, &mut canvas, &mut BoxText);
    tap.set(0.1);
    rt.update(&controller, 2.0, 1.0 / 30.0, &mut canvas, &mut BoxText);

    // Measure 20 steady-state 30 Hz live Retina frames.
    // Before pooling, a single 2× Retina spectrum frame allocated ~35–45 MB
    // of medium `Vec<f32>` mask buffers (`malloc + bzero + madvise`).
    // Now only small transient vectors allocate (the part's `Path` segments
    // and the rasterizer's flattened polylines, ~75 KiB total at 2x). Any
    // single mask or canvas buffer at this size is >= 4 MiB, so a 256 KiB
    // ceiling fails loudly if a framebuffer allocation ever comes back.
    let (mut cpu_ms, mut wall_ms) = (Vec::with_capacity(20), Vec::with_capacity(20));
    let inject_regression = std::env::var_os("STAVE_FRAME_BUDGET_INJECT_REGRESSION").is_some();
    for step in 2..22 {
        let frame_step = if inject_regression {
            2.0 / 30.0
        } else {
            1.0 / 30.0
        };
        let t = step as f64 * frame_step;
        tap.set(t);
        let (started, cpu) = (Instant::now(), thread_cpu_time());
        let (_allocs, bytes, dmg) = bytes_in(Threads::Calling, || {
            rt.update(&controller, 2.0, t, &mut canvas, &mut BoxText)
        });
        // ci/face-budget.sh runs this test with this switch too, to prove
        // that one extra live-spectrum render per frame is visible to its
        // ratio budget. Nothing else sets it.
        if inject_regression {
            tap.set(t + 1.0 / 30.0);
            rt.update(&controller, 2.0, t + 1.0 / 30.0, &mut canvas, &mut BoxText);
        }
        cpu_ms.push((thread_cpu_time() - cpu).as_secs_f64() * 1_000.0);
        wall_ms.push(started.elapsed().as_secs_f64() * 1_000.0);
        assert!(
            matches!(dmg, Damage::Parts(_)),
            "expected live spectrum damage on step {step}"
        );
        assert!(
            bytes < 256 * 1024,
            "frame {step} allocated {bytes} bytes (expected < 256 KiB, zero Mask/Canvas buffers)"
        );
    }

    for samples in [&mut cpu_ms, &mut wall_ms] {
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    }
    let (best_ms, median_ms) = (cpu_ms[0], cpu_ms[cpu_ms.len() / 2]);
    println!(
        "2x Retina live spectrum: best {best_ms:.2} ms, median {median_ms:.2} ms CPU per live frame (wall: best {:.2} ms, median {:.2} ms)",
        wall_ms[0],
        wall_ms[wall_ms.len() / 2]
    );
    println!("FRAME_BUDGET_CPU_SAMPLES_MS={cpu_ms:?}");
    println!("FRAME_BUDGET_WALL_SAMPLES_MS={wall_ms:?}");
    // Budget, in an optimised build: the thread's CPU time, best of the 20
    // frames, because what else runs on the machine only ever adds to a
    // frame. 8 ms is a quarter of a 30 Hz frame on an x86 worker, where
    // the frame measures ~4 ms alone. It moved with the machine and with
    // the steps beside it (m-96fb69dd), so ci/face-budget.sh runs it alone
    // and, once FACE_BUDGET_ENFORCE is set, replaces it: REPORT_ONLY, and
    // these same samples held to a ratio of main's, measured serially.
    if !cfg!(debug_assertions) && std::env::var_os("STAVE_FRAME_BUDGET_REPORT_ONLY").is_none() {
        let budget_ms = 8.0;
        assert!(
            best_ms <= budget_ms,
            "2× Retina live spectrum main-thread cost {best_ms:.2} ms CPU (best of 20) exceeded budget {budget_ms:.2} ms (CPU samples: {cpu_ms:?}, wall: {wall_ms:?})"
        );
    }
}
