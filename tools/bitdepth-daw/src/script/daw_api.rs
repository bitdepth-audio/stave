//! JavaScript property bindings and argument parsers for Bloom's DAW handles:
//! `daw` (`Root`), `daw.transport`, `daw.main`, `music`, `Track`, `Clip`, and `PluginInsert`.

use serde_json::{json, Value};

use crate::automation::Param;
use crate::channel_strip;
use crate::session::{Expr, ExprKind, Kind, Monitor, Note};

use super::ast::Span;
use super::music;
use super::tx::{SessionTx, TxError};
use super::value::{DawHandle, NativeFn, Val};
use super::vm::{Vm, VmError};

impl<'tx, 'st> Vm<'tx, 'st> {
    pub(crate) fn tx_op<T>(
        &mut self,
        span: Span,
        f: impl FnOnce(&mut SessionTx<'st>) -> Result<T, TxError>,
    ) -> Result<T, VmError> {
        match f(self.tx) {
            Ok(v) => Ok(v),
            Err(TxError::Daw(msg)) => Err(self.daw_err(msg, span)),
            Err(TxError::Limit(msg)) => Err(self.limit_err(msg, span)),
        }
    }

    pub(crate) fn obj_prop(&self, oid: usize, key: &str) -> Option<Val> {
        self.objects[oid].get(key).cloned()
    }

    pub(crate) fn req_finite(&mut self, v: &Val, label: &str, span: Span) -> Result<f64, VmError> {
        let n = v.to_num();
        if !n.is_finite() {
            return Err(self.daw_err(format!("{label} must be a finite number"), span));
        }
        Ok(n)
    }

    pub(crate) fn norm_velocity(&mut self, v: f64, span: Span) -> Result<f64, VmError> {
        if (0.0..=1.0).contains(&v) {
            Ok(v)
        } else if (1.0..=127.0).contains(&v) {
            Ok(v / 127.0)
        } else {
            Err(self.daw_err(
                format!("velocity must be 0..=1 (or MIDI 1..=127), not {v}"),
                span,
            ))
        }
    }

    /// An array of tracks (or one track) as ids.
    pub(crate) fn resolve_track_list(&mut self, v: &Val, span: Span) -> Result<Vec<u32>, VmError> {
        match v {
            Val::Array(aid) => {
                let items = self.arrays[*aid].clone();
                items
                    .iter()
                    .map(|x| self.resolve_track_arg(x, span))
                    .collect()
            }
            other => Ok(vec![self.resolve_track_arg(other, span)?]),
        }
    }

    pub(crate) fn resolve_track_arg(&mut self, v: &Val, span: Span) -> Result<u32, VmError> {
        match v {
            Val::Handle(DawHandle::Track(id)) => {
                if self.tx.find_track_index(*id).is_some() {
                    Ok(*id)
                } else {
                    Err(self.daw_err(format!("track {id} no longer exists"), span))
                }
            }
            Val::Num(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => {
                let id = *n as u32;
                if self.tx.find_track_index(id).is_some() {
                    Ok(id)
                } else {
                    Err(self.daw_err(format!("no track {id}"), span))
                }
            }
            Val::Str(name) => self
                .tx
                .find_track_by_name(name)
                .ok_or_else(|| self.daw_err(format!("no track named `{name}`"), span)),
            Val::Object(oid) => {
                if let Some(id_val) = self.obj_prop(*oid, "id") {
                    return self.resolve_track_arg(&id_val, span);
                }
                Err(self.daw_err("expected a Track, track id, or track name", span))
            }
            _ => Err(self.daw_err("expected a Track, track id, or track name", span)),
        }
    }

    pub(crate) fn resolve_clip_arg(&mut self, v: &Val, span: Span) -> Result<u32, VmError> {
        match v {
            Val::Handle(DawHandle::Clip(id)) => Ok(*id),
            Val::Num(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => Ok(*n as u32),
            Val::Object(oid) => {
                if let Some(id_val) = self.obj_prop(*oid, "id") {
                    return self.resolve_clip_arg(&id_val, span);
                }
                Err(self.daw_err("expected a Clip or clip id", span))
            }
            _ => Err(self.daw_err("expected a Clip or clip id", span)),
        }
    }

    pub(crate) fn resolve_clip_list(&mut self, v: &Val, span: Span) -> Result<Vec<u32>, VmError> {
        if let Val::Array(aid) = v {
            let items = self.arrays[*aid].clone();
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                ids.push(self.resolve_clip_arg(&item, span)?);
            }
            Ok(ids)
        } else {
            Ok(vec![self.resolve_clip_arg(v, span)?])
        }
    }

    pub(crate) fn resolve_pitch(&mut self, v: &Val, span: Span) -> Result<u8, VmError> {
        match v {
            Val::Str(s) => music::note_to_midi(s).map_err(|e| self.daw_err(e, span)),
            Val::Num(n) if n.is_finite() && (0.0..=127.0).contains(n) && n.fract() == 0.0 => {
                Ok(*n as u8)
            }
            _ => Err(self.daw_err(
                "expected a MIDI key (0..=127) or note name like \"C3\"",
                span,
            )),
        }
    }

    pub(crate) fn parse_note_val(&mut self, v: &Val, span: Span) -> Result<Note, VmError> {
        match v {
            Val::Array(aid) => {
                let items = self.arrays[*aid].clone();
                if items.len() < 3 {
                    return Err(self.daw_err("note tuple requires [beat, length, keyOrNote, velocity?]", span));
                }
                let beat = self.req_finite(&items[0], "note beat", span)?;
                let len = self.req_finite(&items[1], "note length", span)?;
                let key = self.resolve_pitch(&items[2], span)?;
                let vel = match items.get(3) {
                    None | Some(Val::Undefined) => 0.8,
                    Some(x) => {
                        let raw = self.req_finite(x, "note velocity", span)?;
                        self.norm_velocity(raw, span)?
                    }
                };
                if beat < 0.0 || len <= 0.0 {
                    return Err(self.daw_err("note beat must be >= 0 and length > 0", span));
                }
                Ok(Note::new(beat, len, key, vel as f32))
            }
            Val::Object(oid) => {
                let oid = *oid;
                let beat_v = match self.obj_prop(oid, "beat") {
                    Some(x) => x,
                    None => return Err(self.daw_err("note object needs `beat`", span)),
                };
                let len_v = match self.obj_prop(oid, "length").or_else(|| self.obj_prop(oid, "len")) {
                    Some(x) => x,
                    None => return Err(self.daw_err("note object needs `length` (beats)", span)),
                };
                let key_v = match self.obj_prop(oid, "note").or_else(|| self.obj_prop(oid, "key")) {
                    Some(x) => x,
                    None => return Err(self.daw_err("note object needs `note` (e.g. \"C3\") or `key` (0..127)", span)),
                };
                let vel_opt = self.obj_prop(oid, "velocity");
                let beat = self.req_finite(&beat_v, "note beat", span)?;
                let len = self.req_finite(&len_v, "note length", span)?;
                if beat < 0.0 || len <= 0.0 {
                    return Err(self.daw_err("note beat must be >= 0 and length > 0", span));
                }
                let key = self.resolve_pitch(&key_v, span)?;
                let vel = match vel_opt {
                    None | Some(Val::Undefined) => 0.8,
                    Some(x) => {
                        let raw = self.req_finite(&x, "note velocity", span)?;
                        self.norm_velocity(raw, span)?
                    }
                };
                Ok(Note::new(beat, len, key, vel as f32))
            }
            _ => Err(self.daw_err("note must be { beat, length, note|key, velocity? } or [beat, length, note|key, velocity?]", span)),
        }
    }

    pub(crate) fn parse_notes_arg(
        &mut self,
        v: Option<&Val>,
        span: Span,
    ) -> Result<Vec<Note>, VmError> {
        match v {
            None | Some(Val::Undefined | Val::Null) => Ok(Vec::new()),
            Some(Val::Array(aid)) => {
                let items = self.arrays[*aid].clone();
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.parse_note_val(&item, span)?);
                }
                Ok(out)
            }
            _ => Err(self.daw_err("notes must be an array of notes", span)),
        }
    }

    pub(crate) fn parse_expr_arg(
        &mut self,
        v: Option<&Val>,
        span: Span,
    ) -> Result<Vec<Expr>, VmError> {
        match v {
            None | Some(Val::Undefined | Val::Null) => Ok(Vec::new()),
            Some(Val::Array(aid)) => {
                let items = self.arrays[*aid].clone();
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let Val::Object(oid) = item else {
                        return Err(self.daw_err(
                            "expression event must be an object { beat, kind, cc?, value }",
                            span,
                        ));
                    };
                    let beat_v = self.obj_prop(oid, "beat").unwrap_or(Val::Undefined);
                    let val_v = self.obj_prop(oid, "value").unwrap_or(Val::Undefined);
                    let kind_v = self.obj_prop(oid, "kind");
                    let cc_v = self.obj_prop(oid, "cc").unwrap_or(Val::Undefined);
                    let beat = self.req_finite(&beat_v, "expression beat", span)?;
                    let value = self.req_finite(&val_v, "expression value", span)? as f32;
                    let kind_str = match kind_v {
                        Some(Val::Str(s)) => s.to_ascii_lowercase(),
                        _ => "cc".into(),
                    };
                    let kind = match kind_str.as_str() {
                        "pitch_bend" | "pitchbend" | "bend" => ExprKind::PitchBend,
                        "pressure" | "aftertouch" => ExprKind::Pressure,
                        "sustain" => ExprKind::SUSTAIN,
                        "mod_wheel" | "modwheel" => ExprKind::MOD_WHEEL,
                        "cc" => {
                            let cc = self.req_finite(&cc_v, "expression cc", span)?;
                            if !(0.0..=127.0).contains(&cc) || cc.fract() != 0.0 {
                                return Err(
                                    self.daw_err("MIDI CC number must be an integer 0..=127", span)
                                );
                            }
                            ExprKind::Cc(cc as u8)
                        }
                        other => {
                            return Err(
                                self.daw_err(format!("unknown expression kind `{other}`"), span)
                            )
                        }
                    };
                    out.push(Expr { beat, kind, value });
                }
                Ok(out)
            }
            _ => Err(self.daw_err("expression must be an array of events", span)),
        }
    }

    pub(crate) fn parse_strip_patch(
        &mut self,
        base: channel_strip::Settings,
        v: &Val,
        span: Span,
    ) -> Result<channel_strip::Settings, VmError> {
        let Val::Object(oid) = v else {
            return Err(self.daw_err("strip settings must be an object { eq?, bands?, comp?, threshold?, ratio?, attackMs?, releaseMs? }", span));
        };
        let mut s = base;
        let entries = self.objects[*oid].entries.clone();
        for (k, val) in entries {
            if matches!(val, Val::Undefined) {
                continue;
            }
            match k.as_str() {
                "eq" => s.eq = val.truthy(),
                "comp" => s.comp = val.truthy(),
                "bands" => {
                    let Val::Array(aid) = val else {
                        return Err(self.daw_err("strip.bands must be an array of 6 dB numbers (80, 250, 630, 1600, 4000, 10000 Hz)", span));
                    };
                    let arr = self.arrays[aid].clone();
                    if arr.len() != 6 {
                        return Err(self.daw_err("strip.bands requires exactly 6 numbers", span));
                    }
                    let mut bands = [0.0f32; 6];
                    for (i, b) in arr.iter().enumerate() {
                        bands[i] =
                            (self.req_finite(b, "EQ band dB", span)? as f32).clamp(-12.0, 12.0);
                    }
                    s.bands = bands;
                }
                "threshold" => {
                    s.threshold =
                        (self.req_finite(&val, "threshold", span)? as f32).clamp(-60.0, 0.0)
                }
                "ratio" => {
                    s.ratio = (self.req_finite(&val, "ratio", span)? as f32).clamp(1.0, 20.0)
                }
                "attack" | "attackMs" | "attack_ms" => {
                    s.attack_ms =
                        (self.req_finite(&val, "attackMs", span)? as f32).clamp(0.5, 100.0)
                }
                "release" | "releaseMs" | "release_ms" => {
                    s.release_ms =
                        (self.req_finite(&val, "releaseMs", span)? as f32).clamp(10.0, 1000.0)
                }
                _ => {}
            }
        }
        Ok(s)
    }

    pub(crate) fn parse_automation_param(
        &mut self,
        _track_id: u32,
        v: &Val,
        span: Span,
    ) -> Result<Param, VmError> {
        match v {
            Val::Str(s) => match s.trim() {
                "volume" | "volumeDb" => Ok(Param::Volume),
                "pan" => Ok(Param::Pan),
                other if other.starts_with("send:") => {
                    let rest = &other[5..];
                    let ret_id = if let Ok(id) = rest.parse::<u32>() {
                        id
                    } else {
                        self.tx.find_track_by_name(rest).ok_or_else(|| self.daw_err(format!("no return track `{rest}`"), span))?
                    };
                    Ok(Param::Send(ret_id))
                }
                other if other.starts_with("plugin:") => {
                    let (u, idx) = other[7..]
                        .split_once(':')
                        .ok_or_else(|| self.daw_err("plugin automation string must be `plugin:UID:INDEX`", span))?;
                    let uid: u32 = u.parse().map_err(|_| self.daw_err("invalid plugin uid", span))?;
                    let index = self.resolve_plugin_param_index(uid, &Val::str(idx), span)?;
                    Ok(Param::Plugin { insert: uid, index })
                }
                other => Err(self.daw_err(format!("unknown automation target `{other}` (use \"volume\", \"pan\", \"send:ID\", or {{ plugin, param }})"), span)),
            },
            Val::Object(oid) => {
                if let Some(send_v) = self.obj_prop(*oid, "send") {
                    let ret_id = self.resolve_track_arg(&send_v, span)?;
                    return Ok(Param::Send(ret_id));
                }
                if let Some(plug_v) = self.obj_prop(*oid, "plugin").or_else(|| self.obj_prop(*oid, "insert")) {
                    let uid = match plug_v {
                        Val::Handle(DawHandle::Plugin(u)) => u,
                        Val::Num(n) if n.is_finite() && n >= 0.0 => n as u32,
                        _ => return Err(self.daw_err("`plugin` in automation spec must be a Plugin handle or uid", span)),
                    };
                    let p_v = self.obj_prop(*oid, "param").or_else(|| self.obj_prop(*oid, "index")).unwrap_or(Val::Undefined);
                    let index = self.resolve_plugin_param_index(uid, &p_v, span)?;
                    return Ok(Param::Plugin { insert: uid, index });
                }
                Err(self.daw_err("automation object spec needs `{ send }` or `{ plugin, param }`", span))
            }
            _ => Err(self.daw_err("automation parameter must be \"volume\", \"pan\", \"send:ID\", or `{ plugin, param }`", span)),
        }
    }

    pub(crate) fn parse_automation_points(
        &mut self,
        v: &Val,
        span: Span,
    ) -> Result<Vec<(f64, f32, f32)>, VmError> {
        let Val::Array(aid) = v else {
            return Err(self.daw_err("automation points must be an array of { beat, value, curve? } or [beat, value, curve?]", span));
        };
        let items = self.arrays[*aid].clone();
        let mut pts = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Val::Array(tid) => {
                    let t = self.arrays[tid].clone();
                    if t.len() < 2 {
                        return Err(self
                            .daw_err("automation point tuple needs [beat, value, curve?]", span));
                    }
                    let beat = self.req_finite(&t[0], "point beat", span)?;
                    let val = self.req_finite(&t[1], "point value", span)? as f32;
                    let curve = match t.get(2) {
                        None | Some(Val::Undefined) => 0.0,
                        Some(c) => self.req_finite(c, "point curve", span)? as f32,
                    };
                    pts.push((beat, val, curve));
                }
                Val::Object(oid) => {
                    let Some(b) = self.obj_prop(oid, "beat") else {
                        return Err(self.daw_err("automation point needs `beat`", span));
                    };
                    let Some(val_v) = self.obj_prop(oid, "value") else {
                        return Err(self.daw_err("automation point needs `value`", span));
                    };
                    let curve_v = self.obj_prop(oid, "curve");
                    let beat = self.req_finite(&b, "point beat", span)?;
                    let val = self.req_finite(&val_v, "point value", span)? as f32;
                    let curve = match curve_v {
                        None | Some(Val::Undefined) => 0.0,
                        Some(c) => self.req_finite(&c, "point curve", span)? as f32,
                    };
                    pts.push((beat, val, curve));
                }
                _ => {
                    return Err(self.daw_err(
                        "automation point must be { beat, value, curve? } or [beat, value, curve?]",
                        span,
                    ))
                }
            }
        }
        Ok(pts)
    }

    pub(crate) fn resolve_plugin_param_index(
        &mut self,
        uid: u32,
        v: &Val,
        span: Span,
    ) -> Result<u32, VmError> {
        match v {
            Val::Num(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => Ok(*n as u32),
            Val::Str(s) => {
                if let Ok(idx) = s.trim().parse::<u32>() {
                    return Ok(idx);
                }
                let Some(view) = self.tx.plugin_view(uid) else {
                    return Err(self.daw_err(format!("plugin {uid} is not loaded on the main thread yet; address parameter by numeric index"), span));
                };
                if let Some(p) = view
                    .params
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(s.trim()))
                {
                    return Ok(p.index);
                }
                let needle = s.trim().to_ascii_lowercase();
                let hits: Vec<_> = view
                    .params
                    .iter()
                    .filter(|p| p.name.to_ascii_lowercase().contains(&needle))
                    .collect();
                match hits.as_slice() {
                    [one] => Ok(one.index),
                    [] => Err(self.daw_err(format!("plugin `{}` has no parameter matching `{s}`", view.name), span)),
                    _ => Err(self.daw_err(format!("`{s}` matches multiple parameters on `{}`; give an exact name or index", view.name), span)),
                }
            }
            Val::Object(oid) => {
                if let Some(idx_v) = self.obj_prop(*oid, "index") {
                    return self.resolve_plugin_param_index(uid, &idx_v, span);
                }
                Err(self.daw_err("expected parameter index or parameter name", span))
            }
            _ => Err(self.daw_err("expected parameter index or parameter name", span)),
        }
    }

    pub(crate) fn daw_handle_label(&self, h: DawHandle) -> String {
        match h {
            DawHandle::Root => "Bloom".into(),
            DawHandle::Transport => "Transport".into(),
            DawHandle::Main => "MainBus".into(),
            DawHandle::Music => "Music".into(),
            DawHandle::Track(id) => format!("Track({id})"),
            DawHandle::Clip(id) => format!("Clip({id})"),
            DawHandle::Plugin(uid) => format!("Plugin({uid})"),
        }
    }

    pub(crate) fn daw_own_keys(&self, h: DawHandle) -> Vec<String> {
        let names: &[&str] = match h {
            DawHandle::Root => &["transport", "main"],
            DawHandle::Transport => &[
                "bpm",
                "tempo",
                "num",
                "den",
                "grid",
                "metronome",
                "looping",
                "loopStart",
                "loopLen",
                "start",
                "playhead",
            ],
            DawHandle::Main => &["volumeDb", "pan", "limiter", "ceilingDb", "strip"],
            DawHandle::Music => &[],
            DawHandle::Track(_) => &[
                "id", "kind", "name", "volumeDb", "pan", "mute", "solo", "arm", "monitor", "color",
                "pre", "print", "frozen",
            ],
            DawHandle::Clip(_) => &[
                "id",
                "trackId",
                "name",
                "kind",
                "isMidi",
                "isAudio",
                "file",
                "start",
                "end",
                "span",
                "offset",
                "length",
                "fadeIn",
                "fadeOut",
                "transpose",
                "detune",
            ],
            DawHandle::Plugin(_) => &[
                "uid",
                "id",
                "name",
                "vendor",
                "trackId",
                "bypass",
                "stereoOutputs",
            ],
        };
        names.iter().map(|s| (*s).to_string()).collect()
    }

    pub(crate) fn daw_to_json(&self, h: DawHandle) -> Value {
        match h {
            DawHandle::Root => {
                let t = &self.tx.transport;
                json!({
                    "tempo": t.tempo,
                    "timeSignature": [t.num, t.den],
                    "grid": t.grid,
                    "metronome": t.metronome,
                    "looping": t.looping,
                    "loopStart": t.loop_start,
                    "loopLen": t.loop_len,
                    "start": t.start,
                    "playhead": self.tx.playhead_beat,
                    "busy": self.tx.busy,
                    "mainDb": self.tx.main_db,
                    "selectedTrack": self.tx.selected,
                    "trackCount": self.tx.tracks.len(),
                })
            }
            DawHandle::Transport => {
                let t = &self.tx.transport;
                json!({
                    "bpm": t.tempo,
                    "tempo": t.tempo,
                    "num": t.num,
                    "den": t.den,
                    "grid": t.grid,
                    "metronome": t.metronome,
                    "looping": t.looping,
                    "loopStart": t.loop_start,
                    "loopLen": t.loop_len,
                    "start": t.start,
                    "playhead": self.tx.playhead_beat,
                })
            }
            DawHandle::Main => json!({
                "volumeDb": self.tx.main_db,
                "pan": self.tx.main_strip.pan,
                "limiter": self.tx.main_strip.limiter,
                "ceilingDb": self.tx.main_strip.ceiling_db,
                "strip": strip_to_json(&self.tx.main_strip.strip),
            }),
            DawHandle::Music => json!({ "middleC": "C3", "middleCMidi": 60 }),
            DawHandle::Track(id) => match self.tx.find_track_index(id) {
                Some(ti) => {
                    let t = &self.tx.tracks[ti];
                    json!({
                        "id": t.id,
                        "kind": t.kind,
                        "name": t.name,
                        "volumeDb": t.volume_db,
                        "pan": t.pan,
                        "mute": t.mute,
                        "solo": t.solo,
                        "arm": t.arm,
                        "monitor": t.monitor,
                        "color": t.color,
                        "pre": t.pre,
                        "print": t.print,
                        "frozen": t.frozen.is_some(),
                        "clipCount": t.clips.len(),
                        "pluginCount": t.inserts.len(),
                    })
                }
                None => json!({ "id": id, "deleted": true }),
            },
            DawHandle::Clip(id) => match self.tx.find_clip_pos(id) {
                Some((ti, ci)) => {
                    let track_id = self.tx.tracks[ti].id;
                    let c = &self.tx.tracks[ti].clips[ci];
                    let tempo = self.tx.transport.tempo;
                    json!({
                        "id": c.id,
                        "trackId": track_id,
                        "name": c.name,
                        "kind": if c.is_midi() { "midi" } else { "audio" },
                        "isMidi": c.is_midi(),
                        "isAudio": !c.is_midi(),
                        "file": c.file,
                        "start": c.start,
                        "end": c.end(tempo),
                        "span": c.span(tempo),
                        "offset": c.offset,
                        "length": c.length,
                        "fadeIn": c.fade_in,
                        "fadeOut": c.fade_out,
                        "transpose": c.transpose,
                        "detune": c.detune,
                        "noteCount": c.notes.len(),
                    })
                }
                None => json!({ "id": id, "deleted": true }),
            },
            DawHandle::Plugin(uid) => match self.tx.find_plugin_pos(uid) {
                Some((ti, ii)) => {
                    let track_id = self.tx.tracks[ti].id;
                    let ins = &self.tx.tracks[ti].inserts[ii];
                    json!({
                        "uid": ins.uid,
                        "id": ins.plugin,
                        "name": ins.name,
                        "vendor": ins.vendor,
                        "trackId": track_id,
                        "bypass": ins.bypass,
                        "stereoOutputs": ins.stereo_outputs,
                    })
                }
                None => json!({ "uid": uid, "deleted": true }),
            },
        }
    }

    pub(crate) fn get_daw_prop(
        &mut self,
        h: DawHandle,
        prop: &str,
        span: Span,
    ) -> Result<Val, VmError> {
        let method = |m: &'static str| Ok(Val::Native(NativeFn::HandleMethod(h, m)));
        match h {
            DawHandle::Root => match prop {
                "transport" => Ok(Val::Handle(DawHandle::Transport)),
                "main" => Ok(Val::Handle(DawHandle::Main)),
                "music" => Ok(Val::Handle(DawHandle::Music)),
                "state" => method("state"),
                "tracks" => method("tracks"),
                "track" => method("track"),
                "requireTrack" => method("requireTrack"),
                "selectedTrack" => method("selectedTrack"),
                "selectTrack" => method("selectTrack"),
                "clips" => method("clips"),
                "clip" => method("clip"),
                "plugins" => method("plugins"),
                "findPlugin" => method("findPlugin"),
                "meters" => method("meters"),
                "addTrack" => method("addTrack"),
                "addAudioTrack" => method("addAudioTrack"),
                "addMidiTrack" => method("addMidiTrack"),
                "addReturnTrack" => method("addReturnTrack"),
                "duplicateTrack" => method("duplicateTrack"),
                "deleteTrack" => method("deleteTrack"),
                "groupTracks" => method("groupTracks"),
                "ungroupTracks" => method("ungroupTracks"),
                "setTempo" => method("setTempo"),
                "setTimeSignature" => method("setTimeSignature"),
                "setLoop" => method("setLoop"),
                "locate" => method("locate"),
                "moveClips" => method("moveClips"),
                "splitClips" => method("splitClips"),
                "duplicateClips" => method("duplicateClips"),
                "deleteClips" => method("deleteClips"),
                "crossfade" => method("crossfade"),
                "note" => method("note"),
                "pitch" => method("pitch"),
                "record" | "startRecord" => method("__blocked_record"),
                "setDevice" | "setInput" | "setOutput" | "setBuffer" => method("__blocked_device"),
                "openProject" | "newProject" | "saveProject" | "saveAs" | "importAudio"
                | "exportAudio" | "capture" => method("__blocked_fs"),
                _ => Ok(Val::Undefined),
            },
            DawHandle::Transport => {
                let t = &self.tx.transport;
                match prop {
                    "bpm" | "tempo" => Ok(Val::Num(t.tempo)),
                    "num" => Ok(Val::Num(f64::from(t.num))),
                    "den" => Ok(Val::Num(f64::from(t.den))),
                    "grid" => Ok(Val::Num(f64::from(t.grid))),
                    "metronome" => Ok(Val::Bool(t.metronome)),
                    "looping" => Ok(Val::Bool(t.looping)),
                    "loopStart" => Ok(Val::Num(t.loop_start)),
                    "loopLen" => Ok(Val::Num(t.loop_len)),
                    "start" => Ok(Val::Num(t.start)),
                    "playhead" => Ok(Val::Num(self.tx.playhead_beat)),
                    "setTempo" => method("setTempo"),
                    "setTimeSignature" => method("setTimeSignature"),
                    "setGrid" => method("setGrid"),
                    "setMetronome" => method("setMetronome"),
                    "setLoop" => method("setLoop"),
                    "locate" => method("locate"),
                    "beatsToSeconds" => method("beatsToSeconds"),
                    "secondsToBeats" => method("secondsToBeats"),
                    "barToBeat" => method("barToBeat"),
                    _ => Ok(Val::Undefined),
                }
            }
            DawHandle::Main => match prop {
                "volumeDb" => Ok(Val::Num(f64::from(self.tx.main_db))),
                "pan" => Ok(Val::Num(f64::from(self.tx.main_strip.pan))),
                "limiter" => Ok(Val::Bool(self.tx.main_strip.limiter)),
                "ceilingDb" => Ok(Val::Num(f64::from(self.tx.main_strip.ceiling_db))),
                "strip" => {
                    let j = strip_to_json(&self.tx.main_strip.strip);
                    self.import_json(&j, span)
                }
                "setVolume" => method("setVolume"),
                "setPan" => method("setPan"),
                "setLimiter" => method("setLimiter"),
                "setStrip" => method("setStrip"),
                _ => Ok(Val::Undefined),
            },
            DawHandle::Music => match prop {
                "noteToMidi" => method("noteToMidi"),
                "midiToNote" => method("midiToNote"),
                "scale" => method("scale"),
                "chord" => method("chord"),
                "transpose" => method("transpose"),
                "dbToGain" => method("dbToGain"),
                "gainToDb" => method("gainToDb"),
                _ => Ok(Val::Undefined),
            },
            DawHandle::Track(id) => {
                let Some(ti) = self.tx.find_track_index(id) else {
                    if prop == "id" {
                        return Ok(Val::Num(f64::from(id)));
                    }
                    if prop == "exists" {
                        return Ok(Val::Bool(false));
                    }
                    return Err(self.daw_err(format!("track {id} no longer exists"), span));
                };
                let t = &self.tx.tracks[ti];
                match prop {
                    "id" => Ok(Val::Num(f64::from(t.id))),
                    "exists" => Ok(Val::Bool(true)),
                    "kind" => Ok(Val::str(match t.kind {
                        Kind::Audio => "audio",
                        Kind::Midi => "midi",
                        Kind::Return => "return",
                        Kind::Group => "group",
                    })),
                    "name" => Ok(Val::str(&t.name)),
                    "volumeDb" => Ok(Val::Num(f64::from(t.volume_db))),
                    "pan" => Ok(Val::Num(f64::from(t.pan))),
                    "mute" => Ok(Val::Bool(t.mute)),
                    "solo" => Ok(Val::Bool(t.solo)),
                    "arm" => Ok(Val::Bool(t.arm)),
                    "monitor" => Ok(Val::str(match t.monitor {
                        Monitor::In => "in",
                        Monitor::Auto => "auto",
                        Monitor::Off => "off",
                    })),
                    "color" => Ok(t.color.map_or(Val::Null, |c| Val::Num(f64::from(c)))),
                    "pre" => Ok(Val::Bool(t.pre)),
                    "print" => Ok(Val::Bool(t.print)),
                    "frozen" => Ok(Val::Bool(t.frozen.is_some())),
                    "isGroup" => Ok(Val::Bool(t.is_group())),
                    "folded" => Ok(Val::Bool(t.folded)),
                    "group" => Ok(t
                        .group
                        .map_or(Val::Null, |g| Val::Handle(DawHandle::Track(g)))),
                    "children" => method("children"),
                    "setFolded" => method("setFolded"),
                    "rename" | "setName" => method("rename"),
                    "setVolume" => method("setVolume"),
                    "setPan" => method("setPan"),
                    "setMute" => method("setMute"),
                    "setSolo" => method("setSolo"),
                    "setArm" => method("setArm"),
                    "setMonitor" => method("setMonitor"),
                    "setColor" => method("setColor"),
                    "setPre" => method("setPre"),
                    "setPrint" => method("setPrint"),
                    "setMixer" => method("setMixer"),
                    "sends" => method("sends"),
                    "setSend" => method("setSend"),
                    "clearSend" => method("clearSend"),
                    "strip" => method("strip"),
                    "setStrip" => method("setStrip"),
                    "clips" => method("clips"),
                    "addMidiClip" => method("addMidiClip"),
                    "inserts" | "plugins" => method("plugins"),
                    "addPlugin" => method("addPlugin"),
                    "automation" => method("automation"),
                    "automate" => method("automate"),
                    "clearAutomation" => method("clearAutomation"),
                    "select" => method("select"),
                    "duplicate" => method("duplicate"),
                    "delete" => method("delete"),
                    _ => Ok(Val::Undefined),
                }
            }
            DawHandle::Clip(id) => {
                let Some((ti, ci)) = self.tx.find_clip_pos(id) else {
                    if prop == "id" {
                        return Ok(Val::Num(f64::from(id)));
                    }
                    if prop == "exists" {
                        return Ok(Val::Bool(false));
                    }
                    return Err(self.daw_err(format!("clip {id} no longer exists"), span));
                };
                let track_id = self.tx.tracks[ti].id;
                let tempo = self.tx.transport.tempo;
                let c = &self.tx.tracks[ti].clips[ci];
                match prop {
                    "id" => Ok(Val::Num(f64::from(c.id))),
                    "exists" => Ok(Val::Bool(true)),
                    "trackId" => Ok(Val::Num(f64::from(track_id))),
                    "track" => Ok(Val::Handle(DawHandle::Track(track_id))),
                    "name" => Ok(Val::str(&c.name)),
                    "kind" => Ok(Val::str(if c.is_midi() { "midi" } else { "audio" })),
                    "isMidi" => Ok(Val::Bool(c.is_midi())),
                    "isAudio" => Ok(Val::Bool(!c.is_midi())),
                    "file" => Ok(Val::str(&c.file)),
                    "start" => Ok(Val::Num(c.start)),
                    "end" => Ok(Val::Num(c.end(tempo))),
                    "span" => Ok(Val::Num(c.span(tempo))),
                    "offset" => Ok(Val::Num(c.offset)),
                    "length" => Ok(Val::Num(c.length)),
                    "fadeIn" => Ok(Val::Num(c.fade_in)),
                    "fadeOut" => Ok(Val::Num(c.fade_out)),
                    "transpose" => Ok(Val::Num(f64::from(c.transpose))),
                    "detune" => Ok(Val::Num(f64::from(c.detune))),
                    "rename" | "setName" => method("rename"),
                    "moveTo" => method("moveTo"),
                    "trim" => method("trim"),
                    "setFades" => method("setFades"),
                    "setPitch" => method("setPitch"),
                    "split" => method("split"),
                    "duplicate" => method("duplicate"),
                    "delete" => method("delete"),
                    "notes" => method("notes"),
                    "setNotes" => method("setNotes"),
                    "addNote" => method("addNote"),
                    "addNotes" => method("addNotes"),
                    "clearNotes" => method("clearNotes"),
                    "transposeNotes" => method("transposeNotes"),
                    "quantizeNotes" => method("quantizeNotes"),
                    "expression" => method("expression"),
                    "setExpression" => method("setExpression"),
                    "addCc" => method("addCc"),
                    "addPitchBend" => method("addPitchBend"),
                    "addSustain" => method("addSustain"),
                    _ => Ok(Val::Undefined),
                }
            }
            DawHandle::Plugin(uid) => {
                let Some((ti, ii)) = self.tx.find_plugin_pos(uid) else {
                    if prop == "uid" {
                        return Ok(Val::Num(f64::from(uid)));
                    }
                    if prop == "exists" {
                        return Ok(Val::Bool(false));
                    }
                    return Err(self.daw_err(format!("plugin insert {uid} no longer exists"), span));
                };
                let track_id = self.tx.tracks[ti].id;
                let ins = &self.tx.tracks[ti].inserts[ii];
                match prop {
                    "uid" => Ok(Val::Num(f64::from(ins.uid))),
                    "exists" => Ok(Val::Bool(true)),
                    "id" => Ok(Val::str(&ins.plugin)),
                    "name" => Ok(Val::str(&ins.name)),
                    "vendor" => Ok(Val::str(&ins.vendor)),
                    "trackId" => Ok(Val::Num(f64::from(track_id))),
                    "track" => Ok(Val::Handle(DawHandle::Track(track_id))),
                    "bypass" => Ok(Val::Bool(ins.bypass)),
                    "stereoOutputs" => Ok(Val::Num(f64::from(ins.stereo_outputs))),
                    "setBypass" => method("setBypass"),
                    "toggleBypass" => method("toggleBypass"),
                    "params" => method("params"),
                    "presets" => method("presets"),
                    "setParam" => method("setParam"),
                    "setPreset" => method("setPreset"),
                    "automate" => method("automate"),
                    "remove" => method("remove"),
                    _ => Ok(Val::Undefined),
                }
            }
        }
    }

    pub(crate) fn set_daw_prop(
        &mut self,
        h: DawHandle,
        prop: &str,
        val: Val,
        span: Span,
    ) -> Result<(), VmError> {
        match h {
            DawHandle::Transport => match prop {
                "bpm" | "tempo" => {
                    let bpm = self.req_finite(&val, "bpm", span)?;
                    self.tx_op(span, |tx| tx.update_transport("set_tempo", json!({ "bpm": bpm }), |t| t.tempo = bpm))
                }
                "metronome" => {
                    let on = val.truthy();
                    self.tx_op(span, |tx| tx.update_transport("set_metronome", json!({ "metronome": on }), |t| t.metronome = on))
                }
                "looping" => {
                    let on = val.truthy();
                    self.tx_op(span, |tx| tx.update_transport("set_loop", json!({ "looping": on }), |t| t.looping = on))
                }
                "grid" => {
                    let g = self.req_finite(&val, "grid", span)? as u32;
                    self.tx_op(span, |tx| tx.update_transport("set_grid", json!({ "grid": g }), |t| t.grid = g))
                }
                "start" | "playhead" => {
                    let beat = self.req_finite(&val, prop, span)?;
                    self.tx_op(span, |tx| tx.locate(beat))
                }
                _ => Err(self.daw_err(format!("transport.{prop} is not directly writable"), span)),
            },
            DawHandle::Main => match prop {
                "volumeDb" => {
                    let db = self.req_finite(&val, "volumeDb", span)? as f32;
                    self.tx_op(span, |tx| tx.set_main_volume(db))
                }
                "pan" => {
                    let p = self.req_finite(&val, "pan", span)? as f32;
                    self.tx_op(span, |tx| tx.set_main_pan(p))
                }
                "limiter" => {
                    let on = val.truthy();
                    self.tx_op(span, |tx| tx.set_main_limiter(Some(on), None))
                }
                "ceilingDb" => {
                    let c = self.req_finite(&val, "ceilingDb", span)? as f32;
                    self.tx_op(span, |tx| tx.set_main_limiter(None, Some(c)))
                }
                _ => Err(self.daw_err(format!("main.{prop} is not directly writable"), span)),
            },
            DawHandle::Track(id) => match prop {
                "name" => {
                    let s = self.val_to_string(&val, span)?;
                    self.tx_op(span, |tx| tx.edit_track(id, "rename_track", json!({ "name": s }), |t| t.name = s))
                }
                "volumeDb" => {
                    let db = self.req_finite(&val, "volumeDb", span)? as f32;
                    self.tx_op(span, |tx| tx.edit_track(id, "set_volume", json!({ "volumeDb": db }), |t| t.volume_db = db))
                }
                "pan" => {
                    let p = self.req_finite(&val, "pan", span)? as f32;
                    self.tx_op(span, |tx| tx.edit_track(id, "set_pan", json!({ "pan": p }), |t| t.pan = p))
                }
                "mute" => {
                    let b = val.truthy();
                    self.tx_op(span, |tx| tx.edit_track(id, "set_mute", json!({ "mute": b }), |t| t.mute = b))
                }
                "solo" => {
                    let b = val.truthy();
                    self.tx_op(span, |tx| tx.edit_track(id, "set_solo", json!({ "solo": b }), |t| t.solo = b))
                }
                "arm" => {
                    let b = val.truthy();
                    self.tx_op(span, |tx| tx.edit_track(id, "set_arm", json!({ "arm": b }), |t| t.arm = b))
                }
                "pre" => {
                    let b = val.truthy();
                    self.tx_op(span, |tx| tx.edit_track(id, "set_pre", json!({ "pre": b }), |t| t.pre = b))
                }
                "print" => {
                    let b = val.truthy();
                    self.tx_op(span, |tx| tx.edit_track(id, "set_print", json!({ "print": b }), |t| t.print = b))
                }
                _ => Err(self.daw_err(format!("track.{prop} is read-only or requires a method call"), span)),
            },
            DawHandle::Clip(id) => match prop {
                "name" => {
                    let s = self.val_to_string(&val, span)?;
                    self.tx_op(span, |tx| tx.rename_clip(id, s))
                }
                "start" => {
                    let start = self.req_finite(&val, "start", span)?;
                    self.tx_op(span, |tx| tx.move_clip(id, None, start))
                }
                _ => Err(self.daw_err(format!("clip.{prop} is read-only; use clip methods (moveTo, trim, setFades, setPitch)"), span)),
            },
            DawHandle::Plugin(uid) => match prop {
                "bypass" => {
                    let b = val.truthy();
                    self.tx_op(span, |tx| tx.set_plugin_bypass(uid, b))
                }
                _ => Err(self.daw_err(format!("plugin.{prop} is read-only"), span)),
            },
            _ => Err(self.daw_err(format!("cannot assign `{prop}` on {}", self.daw_handle_label(h)), span)),
        }
    }

    pub(crate) fn call_daw_method(
        &mut self,
        h: DawHandle,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        match h {
            DawHandle::Root => self.call_root_method(name, args, span),
            DawHandle::Transport => self.call_transport_method(name, args, span),
            DawHandle::Main => self.call_main_method(name, args, span),
            DawHandle::Music => self.call_music_method(name, args, span),
            DawHandle::Track(id) => self.call_track_method(id, name, args, span),
            DawHandle::Clip(id) => self.call_clip_method(id, name, args, span),
            DawHandle::Plugin(uid) => self.call_plugin_method(uid, name, args, span),
        }
    }
}

pub(crate) fn parse_track_kind(s: &str) -> Option<Kind> {
    match s.trim().to_ascii_lowercase().as_str() {
        "audio" => Some(Kind::Audio),
        "midi" => Some(Kind::Midi),
        "return" | "aux" => Some(Kind::Return),
        "group" => Some(Kind::Group),
        _ => None,
    }
}

pub(crate) fn parse_monitor(s: &str) -> Option<Monitor> {
    match s.trim().to_ascii_lowercase().as_str() {
        "in" => Some(Monitor::In),
        "auto" => Some(Monitor::Auto),
        "off" => Some(Monitor::Off),
        _ => None,
    }
}

pub(crate) fn strip_to_json(s: &channel_strip::Settings) -> Value {
    json!({
        "eq": s.eq,
        "bands": s.bands,
        "comp": s.comp,
        "threshold": s.threshold,
        "ratio": s.ratio,
        "attackMs": s.attack_ms,
        "releaseMs": s.release_ms,
    })
}
