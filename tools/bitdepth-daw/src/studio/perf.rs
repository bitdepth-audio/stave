//! Load for benchmarks and diagnostics (`/api/perf`, Develop):
//!
//! * the engine: per-block utilisation (callback time / block period) and
//!   CoreAudio overloads, with an audio device;
//! * the UI: how long Bloom's own frames take on the main thread;
//! * each open plugin editor: the main-thread time it costs (its view's
//!   paints, timed by `bitdepth-editor`, and the host's calls into it),
//!   whether it is shown, and whether it is attached to the window.
//!
//! The UI and editor figures answer with or without a device, so a
//! starving editor can be found even when the audio side is fine.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::Instant;

use super::{lock, Shared};

#[cfg(not(target_arch = "wasm32"))]
use bitdepth_editor::EditorTiming;

/// Frames kept for the UI's rolling figures (about 4 s at 60 fps).
const FRAMES_KEPT: usize = 240;

/// One open editor as the dock last placed it.
#[derive(Clone)]
pub struct EditorEntry {
    pub uid: u32,
    pub name: String,
    pub track: Option<u32>,
    pub track_name: String,
    pub visible: bool,
    pub attached: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub timing: Arc<EditorTiming>,
}

/// An editor's counters at the start of the current window.
#[derive(Clone, Copy, Default)]
struct Mark {
    paint_ns: u64,
    paints: u64,
    host_ns: u64,
    at: Option<Instant>,
}

/// The UI's frames and the editors, since the last reset.
struct Book {
    started: Instant,
    /// Each recent frame's main-thread time and when it ended.
    frames: std::collections::VecDeque<(Duration, Instant)>,
    frames_total: u64,
    frame_max: Duration,
    editors: Vec<EditorEntry>,
    /// Per editor uid: its counters at reset, for the since-reset figures.
    base: std::collections::HashMap<u32, Mark>,
}

impl Book {
    fn new() -> Self {
        Book {
            started: Instant::now(),
            frames: std::collections::VecDeque::with_capacity(FRAMES_KEPT),
            frames_total: 0,
            frame_max: Duration::ZERO,
            editors: Vec::new(),
            base: std::collections::HashMap::new(),
        }
    }
}

fn book() -> &'static Mutex<Book> {
    static BOOK: std::sync::OnceLock<Mutex<Book>> = std::sync::OnceLock::new();
    BOOK.get_or_init(|| Mutex::new(Book::new()))
}

fn with_book<R>(f: impl FnOnce(&mut Book) -> R) -> R {
    let mut b = book().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut b)
}

/// Record one of Bloom's UI frames: `took` on the main thread.
pub fn frame(took: Duration) {
    let now = Instant::now();
    with_book(|b| {
        if b.frames.len() == FRAMES_KEPT {
            b.frames.pop_front();
        }
        b.frames.push_back((took, now));
        b.frames_total += 1;
        b.frame_max = b.frame_max.max(took);
    });
}

/// The editors the dock has open now (every frame, from the dock).
pub fn publish_editors(editors: Vec<EditorEntry>) {
    with_book(|b| {
        #[cfg(not(target_arch = "wasm32"))]
        for e in &editors {
            b.base.entry(e.uid).or_insert_with(|| {
                let (paint_ns, paints, host_ns) = e.timing.totals();
                Mark {
                    paint_ns,
                    paints,
                    host_ns,
                    at: Some(Instant::now()),
                }
            });
        }
        b.base
            .retain(|uid, _| editors.iter().any(|e| e.uid == *uid));
        b.editors = editors;
    });
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// The UI's figures over the frames kept.
fn ui_json(b: &Book) -> serde_json::Value {
    let n = b.frames.len();
    if n == 0 {
        return serde_json::json!({ "frames": b.frames_total, "fps": 0.0 });
    }
    let mut took: Vec<f64> = b.frames.iter().map(|(d, _)| ms(*d)).collect();
    let mean = took.iter().sum::<f64>() / n as f64;
    took.sort_by(|a, c| a.partial_cmp(c).unwrap_or(std::cmp::Ordering::Equal));
    let p99 = took[((n as f64 * 0.99).ceil() as usize).clamp(1, n) - 1];
    let span = b.frames.back().map_or(0.0, |(_, last)| {
        b.frames
            .front()
            .map_or(0.0, |(_, first)| last.duration_since(*first).as_secs_f64())
    });
    let fps = if span > 0.0 && n > 1 {
        (n - 1) as f64 / span
    } else {
        0.0
    };
    serde_json::json!({
        "frames": b.frames_total,
        "fps": round2(fps),
        "frame_mean_ms": round2(mean),
        "frame_p99_ms": round2(p99),
        "frame_max_ms": round2(ms(b.frame_max)),
    })
}

/// Each open editor's figures since the last reset (or since it opened).
fn editors_json(b: &Book) -> serde_json::Value {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let now = Instant::now();
        let list: Vec<serde_json::Value> = b
            .editors
            .iter()
            .map(|e| {
                let base = b.base.get(&e.uid).copied().unwrap_or_default();
                let (paint_ns, paints, host_ns) = e.timing.totals();
                let paint_ns = paint_ns.saturating_sub(base.paint_ns);
                let paints = paints.saturating_sub(base.paints);
                let host_ns = host_ns.saturating_sub(base.host_ns);
                let since = base.at.unwrap_or(b.started).max(b.started);
                let secs = now.duration_since(since).as_secs_f64().max(1e-3);
                let main_ns = paint_ns + host_ns;
                serde_json::json!({
                    "uid": e.uid,
                    "name": e.name,
                    "track": e.track,
                    "track_name": e.track_name,
                    "visible": e.visible,
                    "attached": e.attached,
                    "main_thread_pct": round2(main_ns as f64 / 1e9 / secs * 100.0),
                    "paints_per_s": round2(paints as f64 / secs),
                    "paint_mean_ms": round2(if paints > 0 { paint_ns as f64 / paints as f64 / 1e6 } else { 0.0 }),
                    "paint_max_ms": round2(e.timing.max_paint_ns() as f64 / 1e6),
                    "host_ms_per_s": round2(host_ns as f64 / 1e6 / secs),
                })
            })
            .collect();
        serde_json::Value::Array(list)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = b;
        serde_json::Value::Array(Vec::new())
    }
}

/// The engine's load since the last reset, with the device's block and
/// rate (`None` without a device).
pub fn load(st: &Shared) -> Option<serde_json::Value> {
    let s = lock(st);
    let r = s.rig.as_ref()?;
    let u = r.load();
    let d = r.status();
    Some(serde_json::json!({
        "blocks": u.blocks, "mean": u.mean, "p99": u.p99, "p999": u.p999, "max": u.max,
        "late_blocks": u.xruns, "overloads": r.overloads(),
        "buffer_frames": d.buffer_frames, "sample_rate": d.sample_rate,
        "stream_misses": crate::media::stream::misses(),
        "stream_resident_mb": crate::media::stream::resident_bytes() as f64 / 1_048_576.0,
    }))
}

/// Everything `/api/perf` answers: the engine's fields at the top level
/// (as before, with `device: true`), and `ui` and `editors` always.
pub fn report(st: &Shared) -> serde_json::Value {
    let engine = load(st);
    let mut out = match engine {
        Some(serde_json::Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    out.insert("device".into(), serde_json::json!(!out.is_empty()));
    let (ui, editors) = with_book(|b| (ui_json(b), editors_json(b)));
    out.insert("ui".into(), ui);
    out.insert("editors".into(), editors);
    serde_json::Value::Object(out)
}

/// Smoothed real-time DSP load (callback wall time / block period, 0..100+ %).
pub fn dsp_pct(st: &Shared) -> f32 {
    lock(st)
        .rig
        .as_ref()
        .map_or(0.0, |r| (r.dsp_load() * 100.0) as f32)
}

/// Start the load statistics afresh (engine, UI frames and editors).
pub fn reset(st: &Shared) {
    if let Some(r) = lock(st).rig.as_ref() {
        r.reset_load();
    }
    with_book(|b| {
        let editors = std::mem::take(&mut b.editors);
        *b = Book::new();
        b.editors = editors;
        #[cfg(not(target_arch = "wasm32"))]
        for e in &b.editors {
            let (paint_ns, paints, host_ns) = e.timing.totals();
            e.timing.reset_max();
            b.base.insert(
                e.uid,
                Mark {
                    paint_ns,
                    paints,
                    host_ns,
                    at: Some(Instant::now()),
                },
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_answers_ui_and_editors_without_a_device() {
        let st = super::super::test_shared(Vec::new());
        reset(&st);
        for _ in 0..10 {
            frame(Duration::from_millis(2));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let timing = Arc::new(EditorTiming::default());
            timing.add_paint(Duration::from_millis(4));
            timing.add_paint(Duration::from_millis(6));
            publish_editors(vec![EditorEntry {
                uid: 7,
                name: "Slow".into(),
                track: Some(1),
                track_name: "Lead".into(),
                visible: true,
                attached: true,
                timing: timing.clone(),
            }]);
            // Counted from when the dock first published it.
            timing.add_paint(Duration::from_millis(4));
        }
        let r = report(&st);
        assert_eq!(r["device"], serde_json::json!(false));
        assert!(r["ui"]["frames"].as_u64().unwrap() >= 10);
        assert!((r["ui"]["frame_mean_ms"].as_f64().unwrap() - 2.0).abs() < 0.5);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let e = &r["editors"][0];
            assert_eq!(e["uid"], 7);
            assert_eq!(e["attached"], true);
            assert!((e["paint_mean_ms"].as_f64().unwrap() - 4.0).abs() < 0.01);
            assert!((e["paint_max_ms"].as_f64().unwrap() - 6.0).abs() < 0.01);
        }
        publish_editors(Vec::new());
    }
}
