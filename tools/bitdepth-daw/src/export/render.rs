//! The offline render loop: drive the engine block after block, faster
//! than real time, until the range (and its tail) is in every tap, then
//! line each tap up with the timeline.
//!
//! The engine and its plug-ins are prepared for blocks up to at least
//! `bitdepth_engine::RENDER_BLOCK` frames, so a render runs large blocks
//! (`Plan::block`) with nothing re-prepared. It starts by resetting the
//! engine (`AudioEngine::reset`): every plugin plays the range as a fresh
//! instance would, not carrying on from what it played or idled through
//! live (an LFO part-way round, a warm suppressor). A tap's recording starts at the range start but lags it by the
//! latency of the paths into it (PDC); that many leading frames are
//! dropped, so frame 0 of every file is the range start.

use bitdepth_engine::AudioEngine;

use super::job::Job;
use super::spool::{Spool, Take};
use super::taps::Tap;

/// A tail ends after this long silent, seconds.
const HOLD: f64 = 0.2;

/// What to render, in frames from the range start.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// The range's length.
    pub frames: u64,
    /// Longest tail after it, rendered until silence (0 = none).
    pub tail: u64,
    /// Frames per engine block (at most the engine's prepared maximum,
    /// `bitdepth_engine::RENDER_BLOCK` or the device buffer if larger).
    pub block: usize,
}

fn spool(t: &Tap) -> std::sync::MutexGuard<'_, Spool> {
    t.rec
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Render `plan` into `taps` (each lagging by `latency[i]`) from a reset
/// engine; the engine's transport is already playing from the range start
/// (or sent there). Returns each tap's stereo recording, aligned and of
/// one common length, on disk.
pub fn run(
    engine: &mut AudioEngine,
    taps: &[Tap],
    latency: &[u32],
    plan: Plan,
    job: &Job,
) -> Result<Vec<Take>, super::RenderError> {
    let lag = latency.iter().copied().max().unwrap_or(0) as u64;
    let need = plan.frames + lag;
    let cap = need + plan.tail;
    let hold = (HOLD * engine.sample_rate()) as u64;
    let (mut rendered, mut quiet) = (0u64, 0u64);
    engine.reset();
    while rendered < cap {
        if job.cancelled() {
            return Err(super::RenderError::Cancelled);
        }
        let n = (cap - rendered).min(plan.block.max(1) as u64);
        engine.process(&[], &mut [], n as usize);
        let from = rendered;
        rendered += n;
        job.set_progress(rendered.min(need) as f64 / need.max(1) as f64);
        if rendered <= need {
            continue;
        }
        // In the tail: stop once every tap has been silent for `hold`.
        let start = from.max(need);
        let loud = taps
            .iter()
            .zip(latency)
            .any(|(t, &l)| spool(t).loud_end() > start - lag + u64::from(l));
        quiet = if loud { 0 } else { quiet + (rendered - start) };
        if quiet >= hold {
            break;
        }
    }
    // Every tap holds at least `rendered - lag` aligned frames; the file
    // ends where the last tap's tail falls silent.
    let have = rendered - lag;
    let mut len = plan.frames.min(have);
    if plan.tail > 0 {
        for (t, &l) in taps.iter().zip(latency) {
            len = len.max(spool(t).loud_end().saturating_sub(u64::from(l)).min(have));
        }
    }
    taps.iter()
        .zip(latency)
        .map(|(t, &l)| {
            spool(t)
                .finish(u64::from(l), len)
                .map_err(super::RenderError::from)
        })
        .collect()
}
