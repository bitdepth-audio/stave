//! Drops on the arrangement, from Finder or from the browser. An audio
//! file dropped on an audio track's lane becomes a clip at the grid beat
//! under the pointer; dropped anywhere else in the tracks' area it gets a
//! new audio track (several files: the first where it was dropped, the
//! rest on new tracks at the same beat). A plugin dropped on a track is
//! inserted at the end of its chain.
//!
//! Amp models (`.nam`, `.replica.json`), from the browser or Finder, play
//! through Replica on the track they land on, or on a new track when
//! dropped in empty space (studio/amp.rs: a track with Replica loads the
//! model into it; ⌥ adds another). An impulse response from the browser's
//! Amp models place goes into Replica's IR slot the same way; a WAV from
//! Finder does when it is shorter than 2 s and lands on a track that has
//! Replica (models/ir.rs has the rule), and is imported as a clip
//! otherwise. Each played model opens in the device dock.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Stroke};

use super::{Browser, Payload};
use crate::arrange::{Arrange, DropAt};
use crate::models::{self, ir::looks_like_ir};
use crate::session::Kind;
use crate::studio::{self, AmpTarget, Shared, Snapshot};
use crate::theme::*;

/// Where audio dropped at `at` goes: an audio track (or a new one) and a beat.
fn audio_target(s: &Snapshot, at: Option<&DropAt>) -> (Option<u32>, f64) {
    let track = at.and_then(|a| a.track).map(|(id, _)| id).filter(|id| {
        s.tracks
            .iter()
            .any(|t| t.id == *id && t.kind == Kind::Audio)
    });
    (track, at.and_then(|a| a.beat).unwrap_or(s.transport.start))
}

/// Follow drags over the arrangement and take what is dropped; returns an error to show.
pub fn handle(
    ctx: &egui::Context,
    st: &Shared,
    s: &Snapshot,
    arrange: &Arrange,
    b: &mut Browser,
) -> Option<String> {
    let (pos, hovering, dropped, released) = ctx.input(|i| {
        let files: Vec<PathBuf> = i
            .raw
            .dropped_files
            .iter()
            .filter_map(|f| f.path.clone())
            .collect();
        (
            i.pointer.latest_pos(),
            !i.raw.hovered_files.is_empty(),
            files,
            i.pointer.any_released(),
        )
    });
    let at = pos.and_then(|p| arrange.drop_at(p));
    if hovering || b.dragging.is_some() {
        highlight(
            ctx,
            at.as_ref(),
            matches!(
                b.dragging,
                Some(Payload::Plugin { .. } | Payload::Model(_) | Payload::Ir(_))
            ),
        );
    }
    let stack = ctx.input(|i| i.modifiers.alt);
    let on_track = at.as_ref().and_then(|a| a.track).map(|(id, _)| id);
    if let Some(p) = &b.dragging {
        egui::show_tooltip_at_pointer(ctx, egui::Id::new("browser-drag"), |ui| ui.label(p.name()));
    }
    // Finder: wherever the pointer was last seen (outside the tracks: a new track at the start marker).
    let mut err = None;
    if !dropped.is_empty() {
        let (model_files, rest): (Vec<PathBuf>, Vec<PathBuf>) =
            dropped.into_iter().partition(|f| models::is_model_file(f));
        // Several models: the first where it was dropped, the rest on new tracks.
        let mut target = on_track;
        for m in model_files {
            err = play(st, b, target.take(), Some(&m), None, stack).or(err);
        }
        let replica = on_track.is_some_and(|t| studio::has_replica(st, t));
        // One response per Replica: the first short WAV; the rest are clips.
        let ir = rest.iter().position(|f| replica && looks_like_ir(f));
        let mut audio = rest;
        if let Some(i) = ir.map(|i| audio.remove(i)) {
            err = play(st, b, on_track, None, Some(&i), false).or(err);
        }
        let (mut track, beat) = audio_target(s, at.as_ref());
        for f in audio {
            b.import(st, f, track.take(), beat);
        }
    }
    if !released {
        return err;
    }
    // A drag let go outside the tracks' area is dropped on nothing.
    let Some(payload) = b.dragging.take() else {
        return err;
    };
    let at = at?;
    match payload {
        Payload::Audio(path) => {
            let (track, beat) = audio_target(s, Some(&at));
            b.import(st, path, track, beat);
            None
        }
        Payload::Plugin { id, name } => {
            if let Some((track, _)) = at.track {
                studio::add_insert(st, track, &id).err()
            } else if at.in_room {
                let is_inst = studio::installed(st)
                    .iter()
                    .any(|p| p.id == id && p.instrument)
                    || crate::plugin_blurbs::blurb(&name)
                        .is_some_and(|(cat, _)| cat == "Instrument");
                let tid = studio::new_track(st, if is_inst { Kind::Midi } else { Kind::Audio });
                let _ = studio::rename(st, tid, &name);
                if let Some(pan) = at.room_pan {
                    let _ = studio::edit_track(st, tid, |t| t.pan = pan);
                }
                studio::select(st, tid);
                studio::add_insert(st, tid, &id).err()
            } else {
                None
            }
        }
        Payload::Model(m) => play(st, b, on_track, Some(&m), None, stack),
        Payload::Ir(i) => play(st, b, on_track, None, Some(&i), stack),
    }
}

/// Play a model and/or a response through Replica on `track` (a new track
/// if none) and have the window open it in the dock; an error to show.
fn play(
    st: &Shared,
    b: &mut Browser,
    track: Option<u32>,
    model: Option<&Path>,
    ir: Option<&Path>,
    stack: bool,
) -> Option<String> {
    match studio::play_amp(
        st,
        track.map_or(AmpTarget::NewTrack, AmpTarget::Track),
        model,
        ir,
        stack,
    ) {
        Ok(p) => {
            b.open_device = Some(p.uid);
            None
        }
        Err(e) => Some(e),
    }
}

/// Outline where a drop would land: the track row (a plugin) or the beat
/// on an audio lane.
fn highlight(ctx: &egui::Context, at: Option<&DropAt>, plugin: bool) {
    let Some(at) = at else { return };
    let p = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("drop"),
    ));
    if let Some((_, row)) = at.track {
        p.rect_stroke(row.shrink(1.0), 2.0, Stroke::new(1.5_f32, TEAL));
        if let (Some(_), false) = (at.beat, plugin) {
            let x = ctx
                .input(|i| i.pointer.latest_pos())
                .map_or(row.left(), |p| p.x);
            p.line_segment(
                [egui::pos2(x, row.top()), egui::pos2(x, row.bottom())],
                Stroke::new(1.5_f32, TEAL),
            );
        }
    } else if at.in_room {
        if let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) {
            p.circle_stroke(pos, 18.0, Stroke::new(1.5_f32, TEAL));
            p.circle_stroke(
                pos,
                8.0,
                Stroke::new(
                    1.0_f32,
                    egui::Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), 140),
                ),
            );
        }
    }
}
