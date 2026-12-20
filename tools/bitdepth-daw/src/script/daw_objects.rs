//! Methods on `Track`, `Clip`, and `PluginInsert` object handles.

use serde_json::{json, Value};

use crate::automation::Param;
use crate::session::{Expr, ExprKind, Note};

use super::ast::Span;
use super::daw_api::{parse_monitor, strip_to_json};
use super::music;
use super::tx::{describe_param, natural_from_norm};
use super::value::{DawHandle, JsObject, Val};
use super::vm::{Vm, VmError};

impl<'tx, 'st> Vm<'tx, 'st> {
    pub(crate) fn call_track_method(
        &mut self,
        id: u32,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        let me = Val::Handle(DawHandle::Track(id));
        match name {
            "rename" => {
                let s = self.val_to_string(args.first().unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "rename_track", json!({ "name": s }), |t| t.name = s)
                })?;
                Ok(me)
            }
            "setVolume" => {
                let db =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "volumeDb", span)?
                        as f32;
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_volume", json!({ "volumeDb": db }), |t| {
                        t.volume_db = db
                    })
                })?;
                Ok(me)
            }
            "setPan" => {
                let p =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "pan", span)? as f32;
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_pan", json!({ "pan": p }), |t| t.pan = p)
                })?;
                Ok(me)
            }
            "setMute" => {
                let b = args.first().is_none_or(Val::truthy);
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_mute", json!({ "mute": b }), |t| t.mute = b)
                })?;
                Ok(me)
            }
            "setSolo" => {
                let b = args.first().is_none_or(Val::truthy);
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_solo", json!({ "solo": b }), |t| t.solo = b)
                })?;
                Ok(me)
            }
            "setArm" => {
                let b = args.first().is_none_or(Val::truthy);
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_arm", json!({ "arm": b }), |t| t.arm = b)
                })?;
                Ok(me)
            }
            "setMonitor" => {
                let ms = self.val_to_string(args.first().unwrap_or(&Val::Undefined), span)?;
                let mon = parse_monitor(&ms).ok_or_else(|| {
                    self.daw_err(
                        format!("monitor must be \"in\", \"auto\", or \"off\", not `{ms}`"),
                        span,
                    )
                })?;
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_monitor", json!({ "monitor": mon }), |t| {
                        t.monitor = mon
                    })
                })?;
                Ok(me)
            }
            "setColor" => {
                let col = match args.first() {
                    None | Some(Val::Null | Val::Undefined) => None,
                    Some(v) => {
                        Some((self.req_finite(v, "color", span)? as i32).clamp(0, 255) as u8)
                    }
                };
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_color", json!({ "color": col }), |t| t.color = col)
                })?;
                Ok(me)
            }
            "setPre" => {
                let b = args.first().is_none_or(Val::truthy);
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_pre", json!({ "pre": b }), |t| t.pre = b)
                })?;
                Ok(me)
            }
            "setPrint" => {
                let b = args.first().is_none_or(Val::truthy);
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_print", json!({ "print": b }), |t| t.print = b)
                })?;
                Ok(me)
            }
            "setMixer" => {
                let Some(Val::Object(oid)) = args.first() else {
                    return Err(self.daw_err("setMixer expects an object { volumeDb?, pan?, mute?, solo?, arm?, monitor?, color?, pre?, print? }", span));
                };
                self.apply_track_mixer_obj(id, *oid, span)?;
                Ok(me)
            }
            "sends" => {
                let ti = self
                    .tx
                    .find_track_index(id)
                    .ok_or_else(|| self.daw_err(format!("no track {id}"), span))?;
                let mut obj = JsObject::default();
                for (&ret_id, &db) in &self.tx.tracks[ti].sends {
                    obj.set(ret_id.to_string(), Val::Num(f64::from(db)));
                }
                self.alloc_object(obj, span)
            }
            "setSend" => {
                let ret_id =
                    self.resolve_track_arg(args.first().unwrap_or(&Val::Undefined), span)?;
                let db = match args.get(1) {
                    None | Some(Val::Null | Val::Undefined) => None,
                    Some(v) => Some(self.req_finite(v, "send dB", span)? as f32),
                };
                self.tx_op(span, |tx| tx.set_send(id, ret_id, db))?;
                Ok(me)
            }
            "clearSend" => {
                let ret_id =
                    self.resolve_track_arg(args.first().unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| tx.set_send(id, ret_id, None))?;
                Ok(me)
            }
            "strip" => {
                let ti = self
                    .tx
                    .find_track_index(id)
                    .ok_or_else(|| self.daw_err(format!("no track {id}"), span))?;
                let j = strip_to_json(&self.tx.tracks[ti].strip);
                self.import_json(&j, span)
            }
            "setStrip" => {
                let ti = self
                    .tx
                    .find_track_index(id)
                    .ok_or_else(|| self.daw_err(format!("no track {id}"), span))?;
                let base = self.tx.tracks[ti].strip;
                let next =
                    self.parse_strip_patch(base, args.first().unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| tx.set_track_strip(id, next))?;
                Ok(me)
            }
            "clips" => {
                let ti = self
                    .tx
                    .find_track_index(id)
                    .ok_or_else(|| self.daw_err(format!("no track {id}"), span))?;
                let clips: Vec<Val> = self.tx.tracks[ti]
                    .clips
                    .iter()
                    .map(|c| Val::Handle(DawHandle::Clip(c.id)))
                    .collect();
                self.alloc_array(clips, span)
            }
            "addMidiClip" => {
                let (start, length, notes, expr, clip_name) =
                    if let Some(Val::Object(oid)) = args.first() {
                        let oid = *oid;
                        let s_v = self.obj_prop(oid, "start").unwrap_or(Val::Num(0.0));
                        let l_v = self
                            .obj_prop(oid, "length")
                            .or_else(|| self.obj_prop(oid, "beats"))
                            .unwrap_or(Val::Num(4.0));
                        let n_v = self.obj_prop(oid, "notes");
                        let e_v = self.obj_prop(oid, "expression");
                        let nm = self.obj_prop(oid, "name").and_then(|v| {
                            if let Val::Str(s) = v {
                                Some(s.to_string())
                            } else {
                                None
                            }
                        });
                        (
                            self.req_finite(&s_v, "start", span)?,
                            self.req_finite(&l_v, "length", span)?,
                            self.parse_notes_arg(n_v.as_ref(), span)?,
                            self.parse_expr_arg(e_v.as_ref(), span)?,
                            nm,
                        )
                    } else {
                        let s =
                            self.req_finite(args.first().unwrap_or(&Val::Num(0.0)), "start", span)?;
                        let l =
                            self.req_finite(args.get(1).unwrap_or(&Val::Num(4.0)), "length", span)?;
                        let notes = self.parse_notes_arg(args.get(2), span)?;
                        let nm = match args.get(3) {
                            Some(Val::Str(name_s)) => Some(name_s.to_string()),
                            _ => None,
                        };
                        (s, l, notes, Vec::new(), nm)
                    };
                let cid = self.tx_op(span, |tx| {
                    tx.add_midi_clip(id, start, length, notes, expr, clip_name)
                })?;
                Ok(Val::Handle(DawHandle::Clip(cid)))
            }
            "plugins" => {
                let ti = self
                    .tx
                    .find_track_index(id)
                    .ok_or_else(|| self.daw_err(format!("no track {id}"), span))?;
                let list: Vec<Val> = self.tx.tracks[ti]
                    .inserts
                    .iter()
                    .map(|i| Val::Handle(DawHandle::Plugin(i.uid)))
                    .collect();
                self.alloc_array(list, span)
            }
            "addPlugin" => {
                let q = self.val_to_string(args.first().unwrap_or(&Val::Undefined), span)?;
                let uid = self.tx_op(span, |tx| tx.add_plugin(id, &q))?;
                Ok(Val::Handle(DawHandle::Plugin(uid)))
            }
            "automation" => {
                let ti = self
                    .tx
                    .find_track_index(id)
                    .ok_or_else(|| self.daw_err(format!("no track {id}"), span))?;
                let filter_param = match args.first() {
                    None | Some(Val::Undefined | Val::Null) => None,
                    Some(v) => Some(self.parse_automation_param(id, v, span)?),
                };
                let envs: Vec<Value> = self.tx.tracks[ti]
                    .automation
                    .iter()
                    .filter(|e| filter_param.is_none_or(|p| e.param == p))
                    .map(|e| {
                        let pts: Vec<Value> = e
                            .points
                            .iter()
                            .map(|b| json!({ "beat": b.beat, "value": natural_from_norm(e.param, b.value), "normalized": b.value, "curve": b.curve }))
                            .collect();
                        json!({ "param": describe_param(e.param), "enabled": e.enabled, "points": pts })
                    })
                    .collect();
                if filter_param.is_some() {
                    let single = envs.into_iter().next().unwrap_or(Value::Null);
                    self.import_json(&single, span)
                } else {
                    self.import_json(&Value::Array(envs), span)
                }
            }
            "automate" => {
                let param =
                    self.parse_automation_param(id, args.first().unwrap_or(&Val::Undefined), span)?;
                let pts =
                    self.parse_automation_points(args.get(1).unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| tx.set_automation(id, param, pts))?;
                Ok(me)
            }
            "clearAutomation" => {
                let param =
                    self.parse_automation_param(id, args.first().unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| tx.set_automation(id, param, Vec::new()))?;
                Ok(me)
            }
            "select" => {
                self.tx_op(span, |tx| tx.select_track(id))?;
                Ok(me)
            }
            "duplicate" => {
                let new_id = self.tx_op(span, |tx| tx.duplicate_track(id))?;
                Ok(Val::Handle(DawHandle::Track(new_id)))
            }
            "delete" => {
                self.tx_op(span, |tx| tx.delete_track(id))?;
                Ok(Val::Undefined)
            }
            "children" => {
                let kids: Vec<Val> = crate::session::groups::children(&self.tx.tracks, id)
                    .into_iter()
                    .map(|c| Val::Handle(DawHandle::Track(c)))
                    .collect();
                self.alloc_array(kids, span)
            }
            "setFolded" => {
                let on = args.first().is_none_or(Val::truthy);
                let ti = self
                    .tx
                    .find_track_index(id)
                    .ok_or_else(|| self.daw_err(format!("no track {id}"), span))?;
                if !self.tx.tracks[ti].is_group() {
                    return Err(self.daw_err(format!("track {id} is not a group track"), span));
                }
                self.tx_op(span, |tx| {
                    tx.edit_track(id, "set_folded", json!({ "folded": on }), |t| t.folded = on)
                })?;
                Ok(me)
            }
            _ => Err(self.daw_err(format!("unknown track method `{name}`"), span)),
        }
    }

    pub(crate) fn call_clip_method(
        &mut self,
        id: u32,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        let me = Val::Handle(DawHandle::Clip(id));
        match name {
            "rename" => {
                let s = self.val_to_string(args.first().unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| tx.rename_clip(id, s))?;
                Ok(me)
            }
            "moveTo" => {
                let start =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "start", span)?;
                let to_track = match args.get(1) {
                    None | Some(Val::Undefined | Val::Null) => None,
                    Some(tv) => Some(self.resolve_track_arg(tv, span)?),
                };
                self.tx_op(span, |tx| tx.move_clip(id, to_track, start))?;
                Ok(me)
            }
            "trim" => {
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let cur = self.tx.tracks[ti].clips[ci].clone();
                let (start, offset, length) = if let Some(Val::Object(oid)) = args.first() {
                    let oid = *oid;
                    let s = match self.obj_prop(oid, "start") {
                        None | Some(Val::Undefined) => cur.start,
                        Some(v) => self.req_finite(&v, "start", span)?,
                    };
                    let o = match self.obj_prop(oid, "offset") {
                        None | Some(Val::Undefined) => cur.offset,
                        Some(v) => self.req_finite(&v, "offset", span)?,
                    };
                    let l = match self.obj_prop(oid, "length") {
                        None | Some(Val::Undefined) => cur.length,
                        Some(v) => self.req_finite(&v, "length", span)?,
                    };
                    (s, o, l)
                } else {
                    (
                        self.req_finite(args.first().unwrap_or(&Val::Undefined), "start", span)?,
                        self.req_finite(args.get(1).unwrap_or(&Val::Undefined), "offset", span)?,
                        self.req_finite(args.get(2).unwrap_or(&Val::Undefined), "length", span)?,
                    )
                };
                self.tx_op(span, |tx| tx.trim_clip(id, start, offset, length))?;
                Ok(me)
            }
            "setFades" => {
                let fi = self.req_finite(args.first().unwrap_or(&Val::Num(0.0)), "fadeIn", span)?;
                let fo = self.req_finite(args.get(1).unwrap_or(&Val::Num(0.0)), "fadeOut", span)?;
                self.tx_op(span, |tx| tx.set_fades(id, fi, fo))?;
                Ok(me)
            }
            "setPitch" => {
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let cur_detune = self.tx.tracks[ti].clips[ci].detune;
                let transpose = self
                    .req_finite(args.first().unwrap_or(&Val::Undefined), "transpose", span)?
                    .round() as i32;
                let detune = match args.get(1) {
                    None | Some(Val::Undefined | Val::Null) => cur_detune,
                    Some(v) => self.req_finite(v, "detune", span)?.round() as i32,
                };
                self.tx_op(span, |tx| tx.set_pitch(id, transpose, detune))?;
                Ok(me)
            }
            "split" => {
                let at = self.req_finite(args.first().unwrap_or(&Val::Undefined), "at", span)?;
                let ids = self.tx_op(span, |tx| tx.split_clips(&[id], at))?;
                let handles = ids
                    .into_iter()
                    .map(|cid| Val::Handle(DawHandle::Clip(cid)))
                    .collect();
                self.alloc_array(handles, span)
            }
            "duplicate" => {
                let created = self.tx_op(span, |tx| tx.duplicate_clips(&[id]))?;
                Ok(created
                    .first()
                    .copied()
                    .map_or(Val::Null, |cid| Val::Handle(DawHandle::Clip(cid))))
            }
            "delete" => {
                self.tx_op(span, |tx| tx.delete_clips(&[id]))?;
                Ok(Val::Undefined)
            }
            "notes" => {
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let notes: Vec<Value> = self.tx.tracks[ti].clips[ci]
                    .notes
                    .iter()
                    .map(|n| json!({ "beat": n.beat, "length": n.len, "key": n.key, "note": music::midi_to_note(n.key), "velocity": n.velocity }))
                    .collect();
                self.import_json(&Value::Array(notes), span)
            }
            "setNotes" => {
                let notes = self.parse_notes_arg(args.first(), span)?;
                self.tx_op(span, |tx| tx.set_clip_notes(id, notes))?;
                Ok(me)
            }
            "addNote" => {
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let mut notes: Vec<Note> =
                    self.tx.tracks[ti].clips[ci].notes.iter().cloned().collect();
                let new_note = if args.len() == 1
                    && matches!(args.first(), Some(Val::Object(_) | Val::Array(_)))
                {
                    self.parse_note_val(&args[0], span)?
                } else {
                    let beat =
                        self.req_finite(args.first().unwrap_or(&Val::Undefined), "beat", span)?;
                    let len =
                        self.req_finite(args.get(1).unwrap_or(&Val::Undefined), "length", span)?;
                    let key = self.resolve_pitch(args.get(2).unwrap_or(&Val::Undefined), span)?;
                    let vel = match args.get(3) {
                        None | Some(Val::Undefined) => 0.8,
                        Some(v) => {
                            let raw = self.req_finite(v, "velocity", span)?;
                            self.norm_velocity(raw, span)?
                        }
                    };
                    if beat < 0.0 || len <= 0.0 {
                        return Err(self.daw_err("note beat must be >= 0 and length > 0", span));
                    }
                    Note::new(beat, len, key, vel as f32)
                };
                notes.push(new_note);
                self.tx_op(span, |tx| tx.set_clip_notes(id, notes))?;
                Ok(me)
            }
            "addNotes" => {
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let mut notes: Vec<Note> =
                    self.tx.tracks[ti].clips[ci].notes.iter().cloned().collect();
                let more = self.parse_notes_arg(args.first(), span)?;
                notes.extend(more);
                self.tx_op(span, |tx| tx.set_clip_notes(id, notes))?;
                Ok(me)
            }
            "clearNotes" => {
                self.tx_op(span, |tx| tx.set_clip_notes(id, Vec::new()))?;
                Ok(me)
            }
            "transposeNotes" => {
                let semi = self
                    .req_finite(args.first().unwrap_or(&Val::Undefined), "semitones", span)?
                    .round() as i32;
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let notes: Vec<Note> = self.tx.tracks[ti].clips[ci]
                    .notes
                    .iter()
                    .map(|n| Note {
                        key: (i32::from(n.key) + semi).clamp(0, 127) as u8,
                        ..n.clone()
                    })
                    .collect();
                self.tx_op(span, |tx| tx.set_clip_notes(id, notes))?;
                Ok(me)
            }
            "quantizeNotes" => {
                let grid =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "gridBeats", span)?;
                if grid <= 0.0 {
                    return Err(self.daw_err(
                        "quantize gridBeats must be > 0 (e.g. 0.25 for 1/16th notes)",
                        span,
                    ));
                }
                let strength = match args.get(1) {
                    None | Some(Val::Undefined) => 1.0,
                    Some(v) => self.req_finite(v, "strength", span)?.clamp(0.0, 1.0),
                };
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let notes: Vec<Note> = self.tx.tracks[ti].clips[ci]
                    .notes
                    .iter()
                    .map(|n| {
                        let snapped = (n.beat / grid).round() * grid;
                        Note {
                            beat: (n.beat + (snapped - n.beat) * strength).max(0.0),
                            ..n.clone()
                        }
                    })
                    .collect();
                self.tx_op(span, |tx| tx.set_clip_notes(id, notes))?;
                Ok(me)
            }
            "expression" => {
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let evs: Vec<Value> = self.tx.tracks[ti].clips[ci]
                    .expression
                    .iter()
                    .map(|x| match x.kind {
                        ExprKind::Cc(cc) => {
                            json!({ "beat": x.beat, "kind": "cc", "cc": cc, "value": x.value })
                        }
                        ExprKind::PitchBend => {
                            json!({ "beat": x.beat, "kind": "pitch_bend", "value": x.value })
                        }
                        ExprKind::Pressure => {
                            json!({ "beat": x.beat, "kind": "pressure", "value": x.value })
                        }
                    })
                    .collect();
                self.import_json(&Value::Array(evs), span)
            }
            "setExpression" => {
                let evs = self.parse_expr_arg(args.first(), span)?;
                self.tx_op(span, |tx| tx.set_clip_expression(id, evs))?;
                Ok(me)
            }
            "addCc" => {
                let beat =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "beat", span)?;
                let cc = self.req_finite(args.get(1).unwrap_or(&Val::Undefined), "cc", span)?;
                let val =
                    self.req_finite(args.get(2).unwrap_or(&Val::Undefined), "value", span)? as f32;
                if !(0.0..=127.0).contains(&cc) || cc.fract() != 0.0 {
                    return Err(self.daw_err("CC number must be an integer 0..=127", span));
                }
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let mut evs = self.tx.tracks[ti].clips[ci].expression.clone();
                evs.push(Expr {
                    beat,
                    kind: ExprKind::Cc(cc as u8),
                    value: val,
                });
                self.tx_op(span, |tx| tx.set_clip_expression(id, evs))?;
                Ok(me)
            }
            "addPitchBend" => {
                let beat =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "beat", span)?;
                let val =
                    self.req_finite(args.get(1).unwrap_or(&Val::Undefined), "value", span)? as f32;
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let mut evs = self.tx.tracks[ti].clips[ci].expression.clone();
                evs.push(Expr {
                    beat,
                    kind: ExprKind::PitchBend,
                    value: val,
                });
                self.tx_op(span, |tx| tx.set_clip_expression(id, evs))?;
                Ok(me)
            }
            "addSustain" => {
                let beat =
                    self.req_finite(args.first().unwrap_or(&Val::Undefined), "beat", span)?;
                let val = match args.get(1) {
                    Some(Val::Bool(b)) => {
                        if *b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    Some(v) => self.req_finite(v, "value", span)? as f32,
                    None => 1.0,
                };
                let (ti, ci) = self
                    .tx
                    .find_clip_pos(id)
                    .ok_or_else(|| self.daw_err(format!("no clip {id}"), span))?;
                let mut evs = self.tx.tracks[ti].clips[ci].expression.clone();
                evs.push(Expr {
                    beat,
                    kind: ExprKind::SUSTAIN,
                    value: val,
                });
                self.tx_op(span, |tx| tx.set_clip_expression(id, evs))?;
                Ok(me)
            }
            _ => Err(self.daw_err(format!("unknown clip method `{name}`"), span)),
        }
    }

    pub(crate) fn call_plugin_method(
        &mut self,
        uid: u32,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        let me = Val::Handle(DawHandle::Plugin(uid));
        match name {
            "setBypass" => {
                let b = args.first().is_none_or(Val::truthy);
                self.tx_op(span, |tx| tx.set_plugin_bypass(uid, b))?;
                Ok(me)
            }
            "toggleBypass" => {
                let (ti, ii) = self
                    .tx
                    .find_plugin_pos(uid)
                    .ok_or_else(|| self.daw_err(format!("no plugin insert {uid}"), span))?;
                let next = !self.tx.tracks[ti].inserts[ii].bypass;
                self.tx_op(span, |tx| tx.set_plugin_bypass(uid, next))?;
                Ok(me)
            }
            "params" => {
                let params: Vec<Value> = match self.tx.plugin_view(uid) {
                    Some(v) => v
                        .params
                        .into_iter()
                        .map(|p| json!({ "index": p.index, "id": p.id, "name": p.name, "unit": p.unit, "value": p.value, "display": p.display, "steps": p.steps, "readOnly": p.read_only, "automatable": p.automatable }))
                        .collect(),
                    None => Vec::new(),
                };
                self.import_json(&Value::Array(params), span)
            }
            "presets" => {
                let presets: Vec<Value> = self.tx.plugin_view(uid).map_or_else(Vec::new, |v| {
                    v.presets.into_iter().map(Value::String).collect()
                });
                self.import_json(&Value::Array(presets), span)
            }
            "setParam" => {
                let index = self.resolve_plugin_param_index(
                    uid,
                    args.first().unwrap_or(&Val::Undefined),
                    span,
                )?;
                let val = self.req_finite(
                    args.get(1).unwrap_or(&Val::Undefined),
                    "normalized value",
                    span,
                )?;
                self.tx_op(span, |tx| tx.set_plugin_param(uid, index, val))?;
                Ok(me)
            }
            "setPreset" => {
                let preset_arg = args.first().unwrap_or(&Val::Undefined);
                let idx = match preset_arg {
                    Val::Num(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => *n as usize,
                    Val::Str(s) => {
                        let Some(view) = self.tx.plugin_view(uid) else {
                            return Err(self.daw_err(format!("plugin {uid} is not loaded yet; select preset by numeric index"), span));
                        };
                        view.presets
                            .iter()
                            .position(|p| p.eq_ignore_ascii_case(s.trim()))
                            .ok_or_else(|| {
                                self.daw_err(format!("no preset `{s}` on `{}`", view.name), span)
                            })?
                    }
                    _ => {
                        return Err(
                            self.daw_err("setPreset expects a preset index or preset name", span)
                        )
                    }
                };
                self.tx_op(span, |tx| tx.set_plugin_preset(uid, idx))?;
                Ok(me)
            }
            "automate" => {
                let (ti, _) = self
                    .tx
                    .find_plugin_pos(uid)
                    .ok_or_else(|| self.daw_err(format!("no plugin insert {uid}"), span))?;
                let track_id = self.tx.tracks[ti].id;
                let index = self.resolve_plugin_param_index(
                    uid,
                    args.first().unwrap_or(&Val::Undefined),
                    span,
                )?;
                let pts =
                    self.parse_automation_points(args.get(1).unwrap_or(&Val::Undefined), span)?;
                self.tx_op(span, |tx| {
                    tx.set_automation(track_id, Param::Plugin { insert: uid, index }, pts)
                })?;
                Ok(me)
            }
            "remove" => {
                self.tx_op(span, |tx| tx.remove_plugin(uid))?;
                Ok(Val::Undefined)
            }
            _ => Err(self.daw_err(format!("unknown plugin method `{name}`"), span)),
        }
    }
}
