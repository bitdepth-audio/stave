//! Top-level methods on `daw` (`Root`), `daw.transport`, `daw.main`, and `music`.

use serde_json::{json, Value};

use crate::session::Kind;

use super::ast::Span;
use super::daw_api::{parse_monitor, parse_track_kind};
use super::music;
use super::value::{DawHandle, JsObject, Val};
use super::vm::{Vm, VmError};

impl<'tx, 'st> Vm<'tx, 'st> {
    pub(crate) fn call_root_method(
        &mut self,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        match name {
            "__blocked_record" => Err(self.daw_err("starting live recording is blocked inside scripts for safety", span)),
            "__blocked_device" => Err(self.daw_err("changing audio devices or buffer size is blocked inside scripts for safety", span)),
            "__blocked_fs" => Err(self.daw_err("filesystem, project-switching, and hardware-capture operations are blocked in the script sandbox", span)),
            "state" => {
                let j = self.daw_to_json(DawHandle::Root);
                self.import_json(&j, span)
            }
            "tracks" => {
                let handles: Vec<Val> = self.tx.tracks.iter().map(|t| Val::Handle(DawHandle::Track(t.id))).collect();
                self.alloc_array(handles, span)
            }
            "track" => {
                let Some(arg) = args.first() else { return Ok(Val::Null) };
                match arg {
                    Val::Handle(DawHandle::Track(id)) => Ok(if self.tx.find_track_index(*id).is_some() { Val::Handle(DawHandle::Track(*id)) } else { Val::Null }),
                    Val::Num(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => {
                        let id = *n as u32;
                        Ok(if self.tx.find_track_index(id).is_some() { Val::Handle(DawHandle::Track(id)) } else { Val::Null })
                    }
                    Val::Str(s) => Ok(self.tx.find_track_by_name(s).map_or(Val::Null, |id| Val::Handle(DawHandle::Track(id)))),
                    _ => Ok(Val::Null),
                }
            }
            "requireTrack" => {
                let a = args.first().cloned().unwrap_or(Val::Undefined);
                let id = self.resolve_track_arg(&a, span)?;
                Ok(Val::Handle(DawHandle::Track(id)))
            }
            "selectedTrack" => Ok(self.tx.selected.map_or(Val::Null, |id| Val::Handle(DawHandle::Track(id)))),
            "selectTrack" => {
                let a = args.first().cloned().unwrap_or(Val::Undefined);
                let id = self.resolve_track_arg(&a, span)?;
                self.tx_op(span, |tx| tx.select_track(id))?;
                Ok(Val::Handle(DawHandle::Track(id)))
            }
            "clips" => {
                let handles: Vec<Val> = self
                    .tx
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter().map(|c| Val::Handle(DawHandle::Clip(c.id))))
                    .collect();
                self.alloc_array(handles, span)
            }
            "clip" => {
                let Some(arg) = args.first() else { return Ok(Val::Null) };
                if let Val::Num(n) = arg {
                    if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 {
                        let id = *n as u32;
                        if self.tx.find_clip_pos(id).is_some() {
                            return Ok(Val::Handle(DawHandle::Clip(id)));
                        }
                    }
                }
                Ok(Val::Null)
            }
            "plugins" => {
                let list = self.tx.catalog_list();
                let filter = args.first();
                let mut out = Vec::new();
                for p in list {
                    let keep = match filter {
                        None | Some(Val::Undefined | Val::Null) => true,
                        Some(Val::Str(q)) => {
                            let q = q.to_ascii_lowercase();
                            p.name.to_ascii_lowercase().contains(&q) || p.id.to_ascii_lowercase().contains(&q) || p.vendor.to_ascii_lowercase().contains(&q)
                        }
                        Some(Val::Object(oid)) => {
                            let inst_ok = self.objects[*oid].get("instrument").is_none_or(|v| v.truthy() == p.instrument);
                            let bd_ok = self.objects[*oid].get("bitdepth").is_none_or(|v| v.truthy() == p.bitdepth);
                            let fmt_ok = self.objects[*oid].get("format").is_none_or(|v| matches!(v, Val::Str(f) if f.eq_ignore_ascii_case(&p.format)));
                            inst_ok && bd_ok && fmt_ok
                        }
                        _ => true,
                    };
                    if keep {
                        let j = serde_json::to_value(&p).unwrap_or_default();
                        out.push(self.import_json(&j, span)?);
                    }
                }
                self.alloc_array(out, span)
            }
            "findPlugin" => {
                let q = match args.first() {
                    Some(v) => self.val_to_string(v, span)?,
                    None => String::new(),
                };
                match self.tx.resolve_catalog_plugin(&q) {
                    Ok(p) => self.import_json(&serde_json::to_value(&p).unwrap_or_default(), span),
                    Err(_) => Ok(Val::Null),
                }
            }
            "meters" => {
                let m = self.tx.meters();
                let tracks: serde_json::Map<String, Value> = m.tracks.iter().map(|(id, p)| (id.to_string(), json!(p))).collect();
                self.import_json(&json!({ "main": m.main, "input": m.input, "tracks": tracks }), span)
            }
            "addTrack" => self.create_track_with_opts(None, args, span),
            "addAudioTrack" => self.create_track_with_opts(Some(Kind::Audio), args, span),
            "addMidiTrack" => self.create_track_with_opts(Some(Kind::Midi), args, span),
            "addReturnTrack" => self.create_track_with_opts(Some(Kind::Return), args, span),
            "duplicateTrack" => {
                let a = args.first().cloned().unwrap_or(Val::Undefined);
                let id = self.resolve_track_arg(&a, span)?;
                let new_id = self.tx_op(span, |tx| tx.duplicate_track(id))?;
                Ok(Val::Handle(DawHandle::Track(new_id)))
            }
            "deleteTrack" => {
                let a = args.first().cloned().unwrap_or(Val::Undefined);
                let id = self.resolve_track_arg(&a, span)?;
                self.tx_op(span, |tx| tx.delete_track(id))?;
                Ok(Val::Undefined)
            }
            "groupTracks" => {
                let a = args.first().cloned().unwrap_or(Val::Undefined);
                let ids = self.resolve_track_list(&a, span)?;
                let gid = self.tx_op(span, |tx| tx.group_tracks(&ids))?;
                Ok(Val::Handle(DawHandle::Track(gid)))
            }
            "ungroupTracks" => {
                let a = args.first().cloned().unwrap_or(Val::Undefined);
                let ids = self.resolve_track_list(&a, span)?;
                let mut freed = Vec::new();
                for id in ids {
                    freed.extend(self.tx_op(span, |tx| tx.ungroup_tracks(id))?);
                }
                let handles = freed.into_iter().map(|id| Val::Handle(DawHandle::Track(id))).collect();
                self.alloc_array(handles, span)
            }
            "setTempo" | "setTimeSignature" | "setLoop" | "locate" => self.call_transport_method(name, args, span),
            "moveClips" => {
                let Some(Val::Array(aid)) = args.first() else {
                    return Err(self.daw_err("moveClips expects an array of { clip, track?, start }", span));
                };
                let items = self.arrays[*aid].clone();
                let mut moves = Vec::with_capacity(items.len());
                for item in items {
                    let Val::Object(oid) = item else {
                        return Err(self.daw_err("each moveClips entry must be { clip, track?, start }", span));
                    };
                    let clip_v = self.obj_prop(oid, "clip").unwrap_or(Val::Undefined);
                    let start_v = self.obj_prop(oid, "start").unwrap_or(Val::Undefined);
                    let track_v = self.obj_prop(oid, "track");
                    let clip_id = self.resolve_clip_arg(&clip_v, span)?;
                    let start = self.req_finite(&start_v, "start", span)?;
                    let track_id = match track_v {
                        None | Some(Val::Undefined | Val::Null) => {
                            let (ti, _) = self.tx.find_clip_pos(clip_id).ok_or_else(|| self.daw_err(format!("no clip {clip_id}"), span))?;
                            self.tx.tracks[ti].id
                        }
                        Some(tv) => self.resolve_track_arg(&tv, span)?,
                    };
                    moves.push((clip_id, track_id, start));
                }
                self.tx_op(span, |tx| tx.move_clips(&moves))?;
                Ok(Val::Undefined)
            }
            "splitClips" => {
                let a0 = args.first().cloned().unwrap_or(Val::Undefined);
                let a1 = args.get(1).cloned().unwrap_or(Val::Undefined);
                let ids = self.resolve_clip_list(&a0, span)?;
                let at = self.req_finite(&a1, "at", span)?;
                let out_ids = self.tx_op(span, |tx| tx.split_clips(&ids, at))?;
                let handles = out_ids.into_iter().map(|id| Val::Handle(DawHandle::Clip(id))).collect();
                self.alloc_array(handles, span)
            }
            "duplicateClips" => {
                let a0 = args.first().cloned().unwrap_or(Val::Undefined);
                let ids = self.resolve_clip_list(&a0, span)?;
                let created = self.tx_op(span, |tx| tx.duplicate_clips(&ids))?;
                let handles = created.into_iter().map(|id| Val::Handle(DawHandle::Clip(id))).collect();
                self.alloc_array(handles, span)
            }
            "deleteClips" => {
                let a0 = args.first().cloned().unwrap_or(Val::Undefined);
                let ids = self.resolve_clip_list(&a0, span)?;
                self.tx_op(span, |tx| tx.delete_clips(&ids))?;
                Ok(Val::Undefined)
            }
            "crossfade" => {
                let a0 = args.first().cloned().unwrap_or(Val::Undefined);
                let ids = self.resolve_clip_list(&a0, span)?;
                self.tx_op(span, |tx| tx.crossfade_clips(&ids))?;
                Ok(Val::Undefined)
            }
            "note" => {
                let beat = self.req_finite(args.first().unwrap_or(&Val::Undefined), "beat", span)?;
                let length = self.req_finite(args.get(1).unwrap_or(&Val::Undefined), "length", span)?;
                let key = self.resolve_pitch(args.get(2).unwrap_or(&Val::Undefined), span)?;
                let vel = match args.get(3) {
                    None | Some(Val::Undefined) => 0.8,
                    Some(v) => {
                        let raw = self.req_finite(v, "velocity", span)?;
                        self.norm_velocity(raw, span)?
                    }
                };
                if beat < 0.0 || length <= 0.0 {
                    return Err(self.daw_err("note beat must be >= 0 and length > 0", span));
                }
                let mut obj = JsObject::default();
                obj.set("beat".into(), Val::Num(beat));
                obj.set("length".into(), Val::Num(length));
                obj.set("key".into(), Val::Num(f64::from(key)));
                obj.set("note".into(), Val::str(music::midi_to_note(key)));
                obj.set("velocity".into(), Val::Num(vel));
                self.alloc_object(obj, span)
            }
            "pitch" => {
                let k = self.resolve_pitch(args.first().unwrap_or(&Val::Undefined), span)?;
                Ok(Val::Num(f64::from(k)))
            }
            _ => Err(self.daw_err(format!("unknown daw method `{name}`"), span)),
        }
    }

    fn create_track_with_opts(
        &mut self,
        fixed_kind: Option<Kind>,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        let mut kind = fixed_kind.unwrap_or(Kind::Audio);
        let mut name_opt: Option<String> = None;
        let mut mixer_obj: Option<usize> = None;

        match args.first() {
            None | Some(Val::Undefined | Val::Null) => {}
            Some(Val::Str(s)) => {
                if fixed_kind.is_none() {
                    kind = parse_track_kind(s).ok_or_else(|| {
                        self.daw_err(
                            format!(
                                "track kind must be \"audio\", \"midi\", or \"return\", not `{s}`"
                            ),
                            span,
                        )
                    })?;
                    if let Some(second) = args.get(1) {
                        match second {
                            Val::Str(n) => name_opt = Some(n.to_string()),
                            Val::Object(oid) => mixer_obj = Some(*oid),
                            _ => {}
                        }
                    }
                } else {
                    name_opt = Some(s.to_string());
                    if let Some(Val::Object(oid)) = args.get(1) {
                        mixer_obj = Some(*oid);
                    }
                }
            }
            Some(Val::Object(oid)) => {
                mixer_obj = Some(*oid);
                if fixed_kind.is_none() {
                    if let Some(Val::Str(ks)) = self.obj_prop(*oid, "kind") {
                        kind = parse_track_kind(&ks).ok_or_else(|| self.daw_err(format!("track kind must be \"audio\", \"midi\", or \"return\", not `{ks}`"), span))?;
                    }
                }
            }
            _ => return Err(self.daw_err("invalid track creation arguments", span)),
        }
        if let Some(oid) = mixer_obj {
            if let Some(Val::Str(n)) = self.obj_prop(oid, "name") {
                name_opt = Some(n.to_string());
            }
        }
        let id = self.tx_op(span, |tx| tx.add_track(kind, name_opt))?;
        if let Some(oid) = mixer_obj {
            self.apply_track_mixer_obj(id, oid, span)?;
        }
        Ok(Val::Handle(DawHandle::Track(id)))
    }

    pub(crate) fn apply_track_mixer_obj(
        &mut self,
        track_id: u32,
        oid: usize,
        span: Span,
    ) -> Result<(), VmError> {
        let entries = self.objects[oid].entries.clone();
        for (k, v) in entries {
            if matches!(v, Val::Undefined) {
                continue;
            }
            match k.as_str() {
                "kind" | "name" => {}
                "volume" | "volumeDb" | "volume_db" => {
                    let db = self.req_finite(&v, "volumeDb", span)? as f32;
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_volume", json!({ "volumeDb": db }), |t| {
                            t.volume_db = db
                        })
                    })?;
                }
                "pan" => {
                    let p = self.req_finite(&v, "pan", span)? as f32;
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_pan", json!({ "pan": p }), |t| t.pan = p)
                    })?;
                }
                "mute" => {
                    let b = v.truthy();
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_mute", json!({ "mute": b }), |t| t.mute = b)
                    })?;
                }
                "solo" => {
                    let b = v.truthy();
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_solo", json!({ "solo": b }), |t| t.solo = b)
                    })?;
                }
                "arm" => {
                    let b = v.truthy();
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_arm", json!({ "arm": b }), |t| t.arm = b)
                    })?;
                }
                "monitor" => {
                    let ms = self.val_to_string(&v, span)?;
                    let mon = parse_monitor(&ms).ok_or_else(|| {
                        self.daw_err(
                            format!("monitor must be \"in\", \"auto\", or \"off\", not `{ms}`"),
                            span,
                        )
                    })?;
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_monitor", json!({ "monitor": mon }), |t| {
                            t.monitor = mon
                        })
                    })?;
                }
                "color" => {
                    let col = if v.is_nullish() {
                        None
                    } else {
                        Some((self.req_finite(&v, "color", span)? as i32).clamp(0, 255) as u8)
                    };
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_color", json!({ "color": col }), |t| {
                            t.color = col
                        })
                    })?;
                }
                "pre" => {
                    let b = v.truthy();
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_pre", json!({ "pre": b }), |t| t.pre = b)
                    })?;
                }
                "print" => {
                    let b = v.truthy();
                    self.tx_op(span, |tx| {
                        tx.edit_track(track_id, "set_print", json!({ "print": b }), |t| {
                            t.print = b
                        })
                    })?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn call_transport_method(
        &mut self,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        match name {
            "setTempo" => {
                let bpm = self.req_finite(args.first().unwrap_or(&Val::Undefined), "bpm", span)?;
                self.tx_op(span, |tx| {
                    tx.update_transport("set_tempo", json!({ "bpm": bpm }), |t| t.tempo = bpm)
                })?;
                Ok(Val::Handle(DawHandle::Transport))
            }
            "setTimeSignature" => {
                let num =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "numerator", span)?;
                let den =
                    self.req_finite(args.get(1).unwrap_or(&Val::Undefined), "denominator", span)?;
                if num < 1.0 || num.fract() != 0.0 || den < 1.0 || den.fract() != 0.0 {
                    return Err(self.daw_err(
                        "time signature numerator and denominator must be positive integers",
                        span,
                    ));
                }
                let (n, d) = (num as u32, den as u32);
                self.tx_op(span, |tx| {
                    tx.update_transport("set_time_signature", json!({ "num": n, "den": d }), |t| {
                        t.num = n;
                        t.den = d;
                    })
                })?;
                Ok(Val::Handle(DawHandle::Transport))
            }
            "setGrid" => {
                let g = self.req_finite(args.first().unwrap_or(&Val::Undefined), "grid", span)?;
                if g < 0.0 || g.fract() != 0.0 {
                    return Err(self.daw_err("grid must be 0, 1, 2, 4, 8, 16, or 32", span));
                }
                let grid = g as u32;
                self.tx_op(span, |tx| {
                    tx.update_transport("set_grid", json!({ "grid": grid }), |t| t.grid = grid)
                })?;
                Ok(Val::Handle(DawHandle::Transport))
            }
            "setMetronome" => {
                let on = args.first().is_some_and(Val::truthy);
                self.tx_op(span, |tx| {
                    tx.update_transport("set_metronome", json!({ "metronome": on }), |t| {
                        t.metronome = on
                    })
                })?;
                Ok(Val::Handle(DawHandle::Transport))
            }
            "setLoop" => {
                if let Some(Val::Bool(false)) = args.first() {
                    self.tx_op(span, |tx| {
                        tx.update_transport("set_loop", json!({ "looping": false }), |t| {
                            t.looping = false
                        })
                    })?;
                    return Ok(Val::Handle(DawHandle::Transport));
                }
                let start =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "loopStart", span)?;
                let len =
                    self.req_finite(args.get(1).unwrap_or(&Val::Undefined), "loopLen", span)?;
                let enabled = args.get(2).is_none_or(Val::truthy);
                self.tx_op(span, |tx| {
                    tx.update_transport(
                        "set_loop",
                        json!({ "loopStart": start, "loopLen": len, "looping": enabled }),
                        |t| {
                            t.loop_start = start;
                            t.loop_len = len;
                            t.looping = enabled;
                        },
                    )
                })?;
                Ok(Val::Handle(DawHandle::Transport))
            }
            "locate" => {
                let beat =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "beat", span)?;
                self.tx_op(span, |tx| tx.locate(beat))?;
                Ok(Val::Handle(DawHandle::Transport))
            }
            "beatsToSeconds" => {
                let beats =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "beats", span)?;
                Ok(Val::Num(self.tx.transport.seconds(beats)))
            }
            "secondsToBeats" => {
                let secs =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "seconds", span)?;
                Ok(Val::Num(secs * self.tx.transport.tempo / 60.0))
            }
            "barToBeat" => {
                let bar = self.req_finite(args.first().unwrap_or(&Val::Undefined), "bar", span)?;
                if bar < 1.0 {
                    return Err(self.daw_err("bar number is 1-based (bar 1 = beat 0)", span));
                }
                let beats_per_bar =
                    f64::from(self.tx.transport.num) * 4.0 / f64::from(self.tx.transport.den);
                Ok(Val::Num((bar - 1.0) * beats_per_bar))
            }
            _ => Err(self.daw_err(format!("unknown transport method `{name}`"), span)),
        }
    }

    pub(crate) fn call_main_method(
        &mut self,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        match name {
            "setVolume" => {
                let db =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "volumeDb", span)?
                        as f32;
                self.tx_op(span, |tx| tx.set_main_volume(db))?;
                Ok(Val::Handle(DawHandle::Main))
            }
            "setPan" => {
                let p =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "pan", span)? as f32;
                self.tx_op(span, |tx| tx.set_main_pan(p))?;
                Ok(Val::Handle(DawHandle::Main))
            }
            "setLimiter" => {
                let on = args.first().map(Val::truthy);
                let ceiling = match args.get(1) {
                    None | Some(Val::Undefined | Val::Null) => None,
                    Some(v) => Some(self.req_finite(v, "ceilingDb", span)? as f32),
                };
                self.tx_op(span, |tx| tx.set_main_limiter(on, ceiling))?;
                Ok(Val::Handle(DawHandle::Main))
            }
            "setStrip" => {
                let base = self.tx.main_strip.strip;
                let next =
                    self.parse_strip_patch(base, args.first().unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| tx.set_main_strip(next))?;
                Ok(Val::Handle(DawHandle::Main))
            }
            _ => Err(self.daw_err(format!("unknown main bus method `{name}`"), span)),
        }
    }

    pub(crate) fn call_music_method(
        &mut self,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        match name {
            "noteToMidi" => {
                let k = self.resolve_pitch(args.first().unwrap_or(&Val::Undefined), span)?;
                Ok(Val::Num(f64::from(k)))
            }
            "midiToNote" => {
                let k = self.resolve_pitch(args.first().unwrap_or(&Val::Undefined), span)?;
                Ok(Val::str(music::midi_to_note(k)))
            }
            "scale" => {
                let root = self.resolve_pitch(args.first().unwrap_or(&Val::Undefined), span)?;
                let kind = match args.get(1) {
                    Some(v) => self.val_to_string(v, span)?,
                    None => "major".into(),
                };
                let octaves = args.get(2).map_or(1, |v| (v.to_i32().clamp(1, 10)) as u8);
                let keys =
                    music::build_scale(root, &kind, octaves).map_err(|e| self.daw_err(e, span))?;
                let vals = keys.into_iter().map(|k| Val::Num(f64::from(k))).collect();
                self.alloc_array(vals, span)
            }
            "chord" => {
                let root = self.resolve_pitch(args.first().unwrap_or(&Val::Undefined), span)?;
                let quality = match args.get(1) {
                    None | Some(Val::Undefined) => "maj".into(),
                    Some(v) => self.val_to_string(v, span)?,
                };
                let inversion = args.get(2).map_or(0, Val::to_i32);
                let keys = music::build_chord(root, &quality, inversion)
                    .map_err(|e| self.daw_err(e, span))?;
                let vals = keys.into_iter().map(|k| Val::Num(f64::from(k))).collect();
                self.alloc_array(vals, span)
            }
            "transpose" => {
                let key = self.resolve_pitch(args.first().unwrap_or(&Val::Undefined), span)?;
                let semi = self
                    .req_finite(args.get(1).unwrap_or(&Val::Undefined), "semitones", span)?
                    .round() as i32;
                let shifted = (i32::from(key) + semi).clamp(0, 127) as u8;
                if matches!(args.first(), Some(Val::Str(_))) {
                    Ok(Val::str(music::midi_to_note(shifted)))
                } else {
                    Ok(Val::Num(f64::from(shifted)))
                }
            }
            "dbToGain" => {
                let db =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "dB", span)? as f32;
                Ok(Val::Num(f64::from(crate::session::gain(db))))
            }
            "gainToDb" => {
                let g = self.req_finite(args.first().unwrap_or(&Val::Undefined), "gain", span)?;
                Ok(Val::Num(music::gain_to_db(g)))
            }
            _ => Err(self.daw_err(format!("unknown music method `{name}`"), span)),
        }
    }
}
