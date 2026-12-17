//! The engine's load for benchmarks and diagnostics (`/api/perf`): per-block
//! utilisation (callback time / block period) and CoreAudio overloads.

use super::{lock, Shared};

/// The load since the last reset, with the device's block and rate (`None`
/// without a device).
pub fn load(st: &Shared) -> Option<serde_json::Value> {
    let s = lock(st);
    let r = s.rig.as_ref()?;
    let u = r.load();
    let d = r.status();
    Some(serde_json::json!({
        "blocks": u.blocks, "mean": u.mean, "p99": u.p99, "p999": u.p999, "max": u.max,
        "late_blocks": u.xruns, "overloads": r.overloads(),
        "degrade": degrade_json(&r.degrade()),
        "buffer_frames": d.buffer_frames, "sample_rate": d.sample_rate,
        "stream_misses": crate::media::stream::misses(),
        "stream_resident_mb": crate::media::stream::resident_bytes() as f64 / 1_048_576.0,
    }))
}

/// The engine's graceful degradation (`bitdepth_engine::degrade`) for
/// the API: the level now and at its highest, the governor's smoothed
/// load, and what it did, by cause.
pub fn degrade_json(d: &bitdepth_engine::degrade::DegradeStats) -> serde_json::Value {
    use bitdepth_engine::degrade::Level;
    let at: serde_json::Map<String, serde_json::Value> = Level::ALL
        .iter()
        .map(|l| (l.name().to_string(), d.frames_at[*l as usize].into()))
        .collect();
    serde_json::json!({
        "level": d.level.name(),
        "level_index": d.level as u8,
        "peak_level": d.peak_level.name(),
        "load": d.load,
        "smear_allowed": d.smear_allowed,
        "causes": {
            // Blocks not ready when the device needed them: smeared over,
            // played when ready.
            "missed_blocks": d.misses,
            "late_blocks": d.late_blocks,
            // Serial engine: callbacks smeared after one ran long.
            "cascade_skips": d.cascade_skips,
            // Callbacks that still ran past their period.
            "overruns": d.overruns,
        },
        "smeared_callbacks": d.smeared_callbacks,
        "smeared_frames": d.smeared_frames,
        "rendered_ahead": d.rendered_ahead,
        "level_ups": d.level_ups,
        "level_downs": d.level_downs,
        "frames_at_level": at,
    })
}

/// Smoothed real-time DSP load (callback wall time / block period, 0..100+ %).
pub fn dsp_pct(st: &Shared) -> f32 {
    lock(st)
        .rig
        .as_ref()
        .map_or(0.0, |r| (r.dsp_load() * 100.0) as f32)
}

/// Start the load statistics afresh.
pub fn reset(st: &Shared) {
    if let Some(r) = lock(st).rig.as_ref() {
        r.reset_load();
    }
}
