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
        "buffer_frames": d.buffer_frames, "sample_rate": d.sample_rate,
        "stream_misses": crate::media::stream::misses(),
        "stream_resident_mb": crate::media::stream::resident_bytes() as f64 / 1_048_576.0,
    }))
}

/// Start the load statistics afresh.
pub fn reset(st: &Shared) {
    if let Some(r) = lock(st).rig.as_ref() {
        r.reset_load();
    }
}
