//! Atomic staging transaction (`SessionTx`) for safe script execution into Bloom.
//!
//! All reads and mutations happen against `SessionTx` without holding the studio
//! lock or rebuilding the audio graph mid-script. If a script throws an error,
//! exceeds a resource limit, or runs with `dry_run: true`, zero changes reach
//! the running studio. Otherwise, `commit()` applies the whole transaction as a
//! single undo step (`"Run script"`).

use std::collections::HashMap;
use std::sync::Arc;

use bitdepth_plugins::Format;
use serde::Serialize;
use serde_json::{json, Value};

use crate::automation::{self, Bp, Param};
use crate::channel_strip::{self, Master, CEILING_RANGE};
use crate::session::{
    groups, Clip, Expr, ExprKind, Insert, Kind, Monitor, Note, Track, Tracks, Transport, DETUNE,
    MPE_BEND, TRANSPOSE,
};
use crate::studio::script::{begin_script, commit_script, ScriptCommit};
use crate::studio::{self, Installed, PluginView, Shared, FROZEN};

const MIN_CLIP_LEN: f64 = 0.01;
const CROSSFADE_S: f64 = 0.02;
const TOUCH_S: f64 = 0.002;

/// One structured DAW change recorded during script execution (and returned in `mutations`).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Mutation {
    pub op: &'static str,
    pub target: String,
    pub detail: Value,
}

pub enum TxError {
    Daw(String),
    Limit(String),
}

pub struct SessionTx<'a> {
    st: &'a Shared,
    base_revision: u64,
    pub busy: &'static str,
    pub tracks: Tracks,
    pub transport: Transport,
    pub main_db: f32,
    pub main_strip: Master,
    next: u32,
    next_clip: u32,
    pub selected: Option<u32>,
    catalog: Arc<Vec<bitdepth_plugins::PluginInfo>>,
    media_seconds: HashMap<String, f64>,
    pub playhead_beat: f64,
    session_changed: bool,
    located_beat: Option<f64>,
    presets: Vec<(u32, usize)>,
    plugin_params: Vec<(u32, u32, f64)>,
    max_mutations: usize,
    pub mutations: Vec<Mutation>,
}

impl<'a> SessionTx<'a> {
    pub fn begin(st: &'a Shared, max_mutations: usize) -> Self {
        let base = begin_script(st);
        let min_next = base
            .tracks
            .iter()
            .flat_map(|t| std::iter::once(t.id).chain(t.inserts.iter().map(|i| i.uid)))
            .max()
            .map_or(1, |m| m.saturating_add(1));
        let min_clip = base
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.id))
            .max()
            .unwrap_or(0);
        let _ = base.folder;
        Self {
            st,
            base_revision: base.revision,
            busy: base.busy,
            tracks: base.tracks,
            transport: base.transport,
            main_db: base.main_db,
            main_strip: base.main_strip,
            next: base.next.max(min_next),
            next_clip: base.next_clip.max(min_clip),
            selected: base.selected,
            catalog: base.catalog,
            media_seconds: base.media_seconds,
            playhead_beat: base.playhead_beat,
            session_changed: false,
            located_beat: None,
            presets: Vec::new(),
            plugin_params: Vec::new(),
            max_mutations,
            mutations: Vec::new(),
        }
    }

    pub fn commit(self) -> Result<bool, String> {
        commit_script(
            self.st,
            ScriptCommit {
                base_revision: self.base_revision,
                session_changed: self.session_changed,
                tracks: self.tracks,
                transport: self.transport,
                main_db: self.main_db,
                main_strip: self.main_strip,
                next: self.next,
                next_clip: self.next_clip,
                selected: self.selected,
                located_beat: self.located_beat,
                presets: self.presets,
                plugin_params: self.plugin_params,
            },
        )
    }

    fn record_mutation(
        &mut self,
        session_edit: bool,
        op: &'static str,
        target: impl Into<String>,
        detail: Value,
    ) -> Result<(), TxError> {
        if matches!(self.busy, "recording" | "rendering" | "capturing") {
            return Err(TxError::Daw(format!(
                "cannot mutate session while Bloom is {}",
                self.busy
            )));
        }
        if self.mutations.len() >= self.max_mutations {
            return Err(TxError::Limit(format!(
                "mutation limit exceeded ({} DAW operations)",
                self.max_mutations
            )));
        }
        if session_edit {
            self.session_changed = true;
        }
        self.mutations.push(Mutation {
            op,
            target: target.into(),
            detail,
        });
        Ok(())
    }

    pub fn catalog_list(&self) -> Vec<Installed> {
        let mut out = Vec::new();
        for p in self.catalog.iter() {
            let bitdepth = p.is_bitdepth();
            let name = if bitdepth {
                p.name
                    .strip_prefix("Bitdepth")
                    .filter(|n| !n.is_empty())
                    .unwrap_or(&p.name)
                    .trim()
                    .to_string()
            } else {
                p.name.clone()
            };
            if bitdepth
                && p.format != Format::Vst3
                && self
                    .catalog
                    .iter()
                    .any(|q| q.is_bitdepth() && q.name == p.name && q.format == Format::Vst3)
            {
                continue;
            }
            let format = match p.format {
                Format::Vst3 => "VST3",
                Format::Clap => "CLAP",
                Format::AudioUnit => "AU",
            };
            let instrument = p.kind == bitdepth_plugins::Kind::Instrument;
            out.push(Installed {
                id: p.id.to_string(),
                name,
                vendor: p.vendor.clone(),
                format: format.into(),
                bitdepth,
                instrument,
            });
        }
        out
    }

    pub fn resolve_catalog_plugin(&self, query: &str) -> Result<Installed, TxError> {
        let q = query.trim();
        if q.is_empty() {
            return Err(TxError::Daw("plugin id or name cannot be empty".into()));
        }
        let list = self.catalog_list();
        if let Some(p) = list.iter().find(|p| p.id == q) {
            return Ok(p.clone());
        }
        if let Some(p) = list.iter().find(|p| p.name.eq_ignore_ascii_case(q)) {
            return Ok(p.clone());
        }
        let needle = q.to_ascii_lowercase();
        let hits: Vec<&Installed> = list
            .iter()
            .filter(|p| p.name.to_ascii_lowercase().contains(&needle))
            .collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(TxError::Daw(format!("plugin `{q}` is not installed"))),
            many => {
                let names: Vec<&str> = many.iter().take(5).map(|p| p.name.as_str()).collect();
                Err(TxError::Daw(format!(
                    "`{q}` matches several plugins ({}); give an exact name or catalog id",
                    names.join(", ")
                )))
            }
        }
    }

    pub fn meters(&self) -> studio::Meters {
        studio::probe_meters(self.st)
    }

    pub fn plugin_view(&self, uid: u32) -> Option<PluginView> {
        // Only plugins that existed before this script run are loaded in the host right now.
        let mut view = (*studio::plugin_view(self.st, uid).ok()?).clone();
        for &(u, idx, val) in &self.plugin_params {
            if u == uid {
                if let Some(p) = view.params.iter_mut().find(|p| p.index == idx) {
                    p.value = val;
                }
            }
        }
        for &(u, preset) in &self.presets {
            if u == uid && preset < view.presets.len() {
                view.preset = Some(preset);
            }
        }
        Some(view)
    }

    pub fn find_track_index(&self, id: u32) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }

    pub fn find_track_by_name(&self, name: &str) -> Option<u32> {
        self.tracks
            .iter()
            .find(|t| t.name == name)
            .or_else(|| {
                self.tracks
                    .iter()
                    .find(|t| t.name.eq_ignore_ascii_case(name))
            })
            .map(|t| t.id)
    }

    pub fn find_clip_pos(&self, clip_id: u32) -> Option<(usize, usize)> {
        self.tracks.iter().enumerate().find_map(|(ti, t)| {
            t.clips
                .iter()
                .position(|c| c.id == clip_id)
                .map(|ci| (ti, ci))
        })
    }

    fn find_unlocked_clip(&self, clip_id: u32) -> Result<(usize, usize), TxError> {
        let (ti, ci) = self
            .find_clip_pos(clip_id)
            .ok_or_else(|| TxError::Daw(format!("no clip {clip_id}")))?;
        if self.tracks[ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        Ok((ti, ci))
    }

    pub fn find_plugin_pos(&self, uid: u32) -> Option<(usize, usize)> {
        self.tracks.iter().enumerate().find_map(|(ti, t)| {
            t.inserts
                .iter()
                .position(|i| i.uid == uid)
                .map(|ii| (ti, ii))
        })
    }

    pub fn select_track(&mut self, id: u32) -> Result<(), TxError> {
        if self.find_track_index(id).is_none() {
            return Err(TxError::Daw(format!("no track {id}")));
        }
        self.record_mutation(
            false,
            "select_track",
            format!("track:{id}"),
            json!({ "track": id }),
        )?;
        self.selected = Some(id);
        Ok(())
    }

    pub fn add_track(&mut self, kind: Kind, name_override: Option<String>) -> Result<u32, TxError> {
        let id = self.next;
        let n = self.tracks.iter().filter(|t| t.kind == kind).count() + 1;
        let name = name_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| match kind {
                Kind::Audio => format!("Audio {n}"),
                Kind::Midi => format!("MIDI {n}"),
                Kind::Return => "Return".into(),
                Kind::Group => "Group".into(),
            });
        self.record_mutation(
            true,
            "add_track",
            format!("track:{id}"),
            json!({ "id": id, "kind": kind, "name": name }),
        )?;
        self.next += 1;
        let first_return = self
            .tracks
            .iter()
            .position(Track::is_return)
            .unwrap_or(self.tracks.len());
        // Below the selected track and what is in it, in its group (as the studio adds).
        let below = self
            .selected
            .and_then(|s| self.tracks.iter().position(|t| t.id == s))
            .filter(|_| kind != Kind::Return);
        let at = match below {
            None if kind == Kind::Return => self.tracks.len(),
            None => first_return,
            Some(i) => groups::subtree_end(&self.tracks, i).min(first_return),
        };
        let mut t = Track::new(id, kind, name);
        t.group = below
            .map(|i| &self.tracks[i])
            .filter(|s| !s.is_return())
            .and_then(|s| s.group);
        t.arm = matches!(kind, Kind::Audio | Kind::Midi) && !self.tracks.iter().any(|t| t.arm);
        self.tracks.insert(at, t);
        self.selected = Some(id);
        Ok(id)
    }

    pub fn duplicate_track(&mut self, id: u32) -> Result<u32, TxError> {
        if self.find_track_index(id).is_none() {
            return Err(TxError::Daw(format!("no track {id}")));
        }
        let new_id = self.next;
        self.record_mutation(
            true,
            "duplicate_track",
            format!("track:{new_id}"),
            json!({ "from": id, "id": new_id }),
        )?;
        let (span, copies) =
            groups::copy_subtree(&self.tracks, id, &mut self.next, &mut self.next_clip)
                .ok_or_else(|| TxError::Daw(format!("no track {id}")))?;
        let insert_at = if copies[0].is_return() {
            self.tracks.len()
        } else {
            span.end
        };
        self.tracks.splice(insert_at..insert_at, copies);
        self.selected = Some(new_id);
        Ok(new_id)
    }

    /// Delete track `id` (a group with everything in it).
    pub fn delete_track(&mut self, id: u32) -> Result<(), TxError> {
        let span = groups::subtree(&self.tracks, id)
            .ok_or_else(|| TxError::Daw(format!("no track {id}")))?;
        self.record_mutation(
            true,
            "delete_track",
            format!("track:{id}"),
            json!({ "id": id }),
        )?;
        let gone: Vec<u32> = self.tracks.drain(span.clone()).map(|t| t.id).collect();
        for &id in &gone {
            self.forget_track(id);
        }
        if self.selected.is_some_and(|s| gone.contains(&s)) {
            self.selected = self
                .tracks
                .get(span.start)
                .or_else(|| self.tracks.last())
                .map(|t| t.id);
        }
        Ok(())
    }

    /// Remove what names track `id`: instrument inputs, sends and send automation.
    fn forget_track(&mut self, id: u32) {
        for t in &mut self.tracks {
            if t.plugin_input.is_some_and(|p| p.track == id)
                || t.parked_plugin_input.is_some_and(|p| p.input.track == id)
            {
                t.disconnect_plugin_input();
            }
            let send = Param::Send(id);
            if t.sends.contains_key(&id) {
                t.sends.remove(&id);
            }
            if t.envelope(send).is_some() {
                t.automation.retain(|e| e.param != send);
            }
            if t.lanes.contains(&send) {
                t.lanes.retain(|p| *p != send);
            }
        }
    }

    /// Put `ids` into a new group track at the first of them (see `session::groups::group`).
    pub fn group_tracks(&mut self, ids: &[u32]) -> Result<u32, TxError> {
        for &id in ids {
            self.find_track_index(id)
                .ok_or_else(|| TxError::Daw(format!("no track {id}")))?;
        }
        let gid = self.next;
        let mut planned = self.tracks.clone().into_vec();
        groups::group(
            &mut planned,
            ids,
            Track::new(gid, Kind::Group, "Group".into()),
        )
        .map_err(TxError::Daw)?;
        self.record_mutation(
            true,
            "group_tracks",
            format!("track:{gid}"),
            json!({ "id": gid, "tracks": ids }),
        )?;
        self.next += 1;
        self.tracks = planned.into();
        self.selected = Some(gid);
        Ok(gid)
    }

    /// Dissolve group `id`; returns its children.
    pub fn ungroup_tracks(&mut self, id: u32) -> Result<Vec<u32>, TxError> {
        let mut planned = self.tracks.clone().into_vec();
        let kids = groups::ungroup(&mut planned, id).map_err(TxError::Daw)?;
        self.record_mutation(
            true,
            "ungroup_tracks",
            format!("track:{id}"),
            json!({ "id": id, "tracks": kids }),
        )?;
        self.tracks = planned.into();
        self.forget_track(id);
        if self.selected == Some(id) {
            self.selected = kids.first().copied();
        }
        Ok(kids)
    }

    pub fn edit_track(
        &mut self,
        id: u32,
        op: &'static str,
        detail: Value,
        f: impl FnOnce(&mut Track),
    ) -> Result<(), TxError> {
        let ti = self
            .find_track_index(id)
            .ok_or_else(|| TxError::Daw(format!("no track {id}")))?;
        self.record_mutation(true, op, format!("track:{id}"), detail)?;
        let t = &mut self.tracks[ti];
        f(t);
        if t.parked_plugin_input.is_some() {
            t.arm = false;
            t.monitor = Monitor::Off;
        }
        if t.is_group() {
            t.arm = false;
        }
        t.volume_db = t.volume_db.clamp(-70.0, 6.0);
        t.pan = t.pan.clamp(-1.0, 1.0);
        for v in t.sends.values_mut() {
            *v = v.clamp(-70.0, 6.0);
        }
        t.sends.retain(|_, v| *v > -70.0);
        Ok(())
    }

    pub fn set_send(
        &mut self,
        track_id: u32,
        return_id: u32,
        db: Option<f32>,
    ) -> Result<(), TxError> {
        let ti = self
            .find_track_index(track_id)
            .ok_or_else(|| TxError::Daw(format!("no track {track_id}")))?;
        let ri = self
            .find_track_index(return_id)
            .ok_or_else(|| TxError::Daw(format!("no return track {return_id}")))?;
        if !self.tracks[ri].is_return() {
            return Err(TxError::Daw(format!(
                "track {return_id} is not a return track"
            )));
        }
        if self.tracks[ti].is_return() && ri <= ti {
            return Err(TxError::Daw(
                "a return track can only send to later return tracks".into(),
            ));
        }
        if let Some(v) = db {
            if !v.is_finite() {
                return Err(TxError::Daw(
                    "send level (dB) must be a finite number".into(),
                ));
            }
        }
        self.edit_track(
            track_id,
            "set_send",
            json!({ "return": return_id, "db": db }),
            |t| match db {
                Some(v) if v > -70.0 => {
                    t.sends.insert(return_id, v.clamp(-70.0, 6.0));
                }
                _ => {
                    t.sends.remove(&return_id);
                }
            },
        )
    }

    pub fn set_track_strip(
        &mut self,
        track_id: u32,
        next: channel_strip::Settings,
    ) -> Result<(), TxError> {
        let ti = self
            .find_track_index(track_id)
            .ok_or_else(|| TxError::Daw(format!("no track {track_id}")))?;
        self.record_mutation(
            true,
            "set_strip",
            format!("track:{track_id}"),
            serde_json::to_value(next).unwrap_or_default(),
        )?;
        self.tracks[ti].strip = next;
        Ok(())
    }

    pub fn set_main_volume(&mut self, db: f32) -> Result<(), TxError> {
        if !db.is_finite() {
            return Err(TxError::Daw("main volumeDb must be a finite number".into()));
        }
        let clamped = db.clamp(-70.0, 6.0);
        self.record_mutation(
            true,
            "set_main_volume",
            "main",
            json!({ "volumeDb": clamped }),
        )?;
        self.main_db = clamped;
        Ok(())
    }

    pub fn set_main_pan(&mut self, pan: f32) -> Result<(), TxError> {
        if !pan.is_finite() {
            return Err(TxError::Daw("main pan must be a finite number".into()));
        }
        let clamped = pan.clamp(-1.0, 1.0);
        self.record_mutation(true, "set_main_pan", "main", json!({ "pan": clamped }))?;
        self.main_strip.pan = clamped;
        Ok(())
    }

    pub fn set_main_limiter(
        &mut self,
        on: Option<bool>,
        ceiling_db: Option<f32>,
    ) -> Result<(), TxError> {
        if let Some(c) = ceiling_db {
            if !c.is_finite() {
                return Err(TxError::Daw(
                    "limiter ceilingDb must be a finite number".into(),
                ));
            }
        }
        if let Some(v) = on {
            self.main_strip.limiter = v;
        }
        if let Some(c) = ceiling_db {
            self.main_strip.ceiling_db = c.clamp(*CEILING_RANGE.start(), *CEILING_RANGE.end());
        }
        self.record_mutation(
            true,
            "set_main_limiter",
            "main",
            json!({ "on": self.main_strip.limiter, "ceilingDb": self.main_strip.ceiling_db }),
        )
    }

    pub fn set_main_strip(&mut self, next: channel_strip::Settings) -> Result<(), TxError> {
        self.record_mutation(
            true,
            "set_main_strip",
            "main",
            serde_json::to_value(next).unwrap_or_default(),
        )?;
        self.main_strip.strip = next;
        Ok(())
    }

    pub fn update_transport(
        &mut self,
        op: &'static str,
        detail: Value,
        f: impl FnOnce(&mut Transport),
    ) -> Result<(), TxError> {
        let mut next = self.transport.clone();
        f(&mut next);
        if !next.tempo.is_finite()
            || !next.loop_start.is_finite()
            || !next.loop_len.is_finite()
            || !next.start.is_finite()
        {
            return Err(TxError::Daw(
                "transport values must be finite numbers".into(),
            ));
        }
        next.check().map_err(TxError::Daw)?;
        let session_edit = (Transport {
            start: self.transport.start,
            ..next.clone()
        }) != self.transport;
        self.record_mutation(session_edit, op, "transport", detail)?;
        self.transport = next;
        Ok(())
    }

    pub fn locate(&mut self, beat: f64) -> Result<(), TxError> {
        if !beat.is_finite() || beat < 0.0 {
            return Err(TxError::Daw("beat must be a finite number >= 0".into()));
        }
        self.record_mutation(false, "locate", "transport", json!({ "beat": beat }))?;
        self.transport.start = beat;
        self.playhead_beat = beat;
        self.located_beat = Some(beat);
        Ok(())
    }

    fn new_clip_id(&mut self) -> u32 {
        self.next_clip += 1;
        self.next_clip
    }

    fn place_clip(&mut self, ti: usize, clip: Clip) {
        let tempo = self.transport.tempo;
        let (a, b) = (clip.start, clip.end(tempo));
        let mut kept = Vec::new();
        for c in std::mem::take(&mut self.tracks[ti].clips) {
            let (ca, cb) = (c.start, c.end(tempo));
            if cb <= a || ca >= b {
                kept.push(c);
                continue;
            }
            if ca < a {
                let mut left = c.clone();
                left.length = c.units(a - ca, tempo);
                left.fade_out = left.fade_out.min(left.length);
                kept.push(left);
            }
            if cb > b {
                let cut = c.units(b - ca, tempo);
                let mut right = c.clone();
                right.start = b;
                right.offset += cut;
                right.length -= cut;
                right.fade_in = right.fade_in.min(right.length);
                if ca < a {
                    right.id = 0;
                }
                kept.push(right);
            }
        }
        for c in &mut kept {
            if c.id == 0 {
                c.id = self.new_clip_id();
            }
        }
        kept.retain(|c| c.length >= MIN_CLIP_LEN);
        kept.push(clip);
        kept.sort_by(|x, y| x.start.total_cmp(&y.start));
        self.tracks[ti].clips = kept.into();
    }

    pub fn add_midi_clip(
        &mut self,
        track_id: u32,
        start: f64,
        length: f64,
        notes: Vec<Note>,
        expression: Vec<Expr>,
        name: Option<String>,
    ) -> Result<u32, TxError> {
        if !start.is_finite() || start < 0.0 {
            return Err(TxError::Daw("clip start must be a finite beat >= 0".into()));
        }
        if !length.is_finite() || length <= 0.0 {
            return Err(TxError::Daw(
                "clip length must be a positive finite beat count".into(),
            ));
        }
        let ti = self
            .find_track_index(track_id)
            .ok_or_else(|| TxError::Daw(format!("no track {track_id}")))?;
        if self.tracks[ti].kind != Kind::Midi {
            return Err(TxError::Daw(
                "MIDI clips can only be added to MIDI tracks".into(),
            ));
        }
        if self.tracks[ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        let id = self.next_clip + 1;
        let tidy_n = tidy_notes(notes);
        let tidy_e = tidy_expression(expression);
        self.record_mutation(
            true,
            "add_midi_clip",
            format!("clip:{id}"),
            json!({ "id": id, "track": track_id, "start": start, "length": length, "notes": tidy_n.len() }),
        )?;
        self.next_clip = id;
        let n = self.tracks[ti].clips.len() + 1;
        let clip_name = name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("{} {n}", self.tracks[ti].name));
        let clip = Clip {
            id,
            name: clip_name,
            file: String::new(),
            start,
            offset: 0.0,
            length,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: tidy_n.into(),
            expression: tidy_e,
            transpose: 0,
            detune: 0,
        };
        self.place_clip(ti, clip);
        Ok(id)
    }

    pub fn rename_clip(&mut self, clip_id: u32, name: String) -> Result<(), TxError> {
        let (ti, ci) = self.find_unlocked_clip(clip_id)?;
        self.record_mutation(
            true,
            "rename_clip",
            format!("clip:{clip_id}"),
            json!({ "name": name }),
        )?;
        self.tracks[ti].clips[ci].name = name;
        Ok(())
    }

    pub fn set_clip_notes(&mut self, clip_id: u32, notes: Vec<Note>) -> Result<(), TxError> {
        let (ti, ci) = self.find_unlocked_clip(clip_id)?;
        if self.tracks[ti].kind != Kind::Midi || !self.tracks[ti].clips[ci].is_midi() {
            return Err(TxError::Daw("only MIDI clips hold notes".into()));
        }
        let tidied = tidy_notes(notes);
        self.record_mutation(
            true,
            "set_notes",
            format!("clip:{clip_id}"),
            json!({ "notes": tidied.len() }),
        )?;
        self.tracks[ti].clips[ci].notes = tidied.into();
        Ok(())
    }

    pub fn set_clip_expression(&mut self, clip_id: u32, expr: Vec<Expr>) -> Result<(), TxError> {
        let (ti, ci) = self.find_unlocked_clip(clip_id)?;
        if self.tracks[ti].kind != Kind::Midi || !self.tracks[ti].clips[ci].is_midi() {
            return Err(TxError::Daw(
                "only MIDI clips hold expression events".into(),
            ));
        }
        let tidied = tidy_expression(expr);
        self.record_mutation(
            true,
            "set_expression",
            format!("clip:{clip_id}"),
            json!({ "events": tidied.len() }),
        )?;
        self.tracks[ti].clips[ci].expression = tidied;
        Ok(())
    }

    pub fn move_clip(
        &mut self,
        clip_id: u32,
        target_track: Option<u32>,
        start: f64,
    ) -> Result<(), TxError> {
        if !start.is_finite() || start < 0.0 {
            return Err(TxError::Daw("clip start must be a finite beat >= 0".into()));
        }
        let (from_ti, ci) = self.find_unlocked_clip(clip_id)?;
        let kind = self.tracks[from_ti].kind;
        let to_id = target_track.unwrap_or(self.tracks[from_ti].id);
        let to_ti = self
            .find_track_index(to_id)
            .ok_or_else(|| TxError::Daw(format!("no track {to_id}")))?;
        if self.tracks[to_ti].kind != kind {
            return Err(TxError::Daw(
                "clips can only move between tracks of the same kind".into(),
            ));
        }
        if self.tracks[to_ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        self.record_mutation(
            true,
            "move_clip",
            format!("clip:{clip_id}"),
            json!({ "track": to_id, "start": start }),
        )?;
        let mut c = self.tracks[from_ti].clips.remove(ci);
        c.start = start;
        self.place_clip(to_ti, c);
        Ok(())
    }

    pub fn move_clips(&mut self, moves: &[(u32, u32, f64)]) -> Result<(), TxError> {
        for &(_, _, start) in moves {
            if !start.is_finite() || start < 0.0 {
                return Err(TxError::Daw("clip start must be a finite beat >= 0".into()));
            }
        }
        if moves.is_empty() {
            return Ok(());
        }
        self.record_mutation(true, "move_clips", "clips", json!({ "count": moves.len() }))?;
        let mut lifted = Vec::new();
        for &(id, to, start) in moves {
            let (from_ti, ci) = self.find_unlocked_clip(id)?;
            let kind = self.tracks[from_ti].kind;
            let to_ti = self
                .find_track_index(to)
                .ok_or_else(|| TxError::Daw(format!("no track {to}")))?;
            if self.tracks[to_ti].kind != kind {
                return Err(TxError::Daw(
                    "clips can only move between tracks of the same kind".into(),
                ));
            }
            if self.tracks[to_ti].frozen.is_some() {
                return Err(TxError::Daw(FROZEN.into()));
            }
            let mut c = self.tracks[from_ti].clips.remove(ci);
            c.start = start;
            lifted.push((to, c));
        }
        for (to, c) in lifted {
            if let Some(ti) = self.find_track_index(to) {
                self.place_clip(ti, c);
            }
        }
        Ok(())
    }

    pub fn trim_clip(
        &mut self,
        clip_id: u32,
        start: f64,
        offset: f64,
        length: f64,
    ) -> Result<(), TxError> {
        if !start.is_finite()
            || start < 0.0
            || !offset.is_finite()
            || offset < 0.0
            || !length.is_finite()
            || length <= 0.0
        {
            return Err(TxError::Daw(
                "trim start, offset (>= 0) and length (> 0) must be finite numbers".into(),
            ));
        }
        let (ti, ci) = self.find_unlocked_clip(clip_id)?;
        let file = &self.tracks[ti].clips[ci].file;
        let file_len = if file.is_empty() {
            f64::MAX
        } else {
            self.media_seconds.get(file).copied().unwrap_or(f64::MAX)
        };
        if file_len < MIN_CLIP_LEN {
            return Err(TxError::Daw("audio source is too short to trim".into()));
        }
        self.record_mutation(
            true,
            "trim_clip",
            format!("clip:{clip_id}"),
            json!({ "start": start, "offset": offset, "length": length }),
        )?;
        let mut c = self.tracks[ti].clips.remove(ci);
        c.offset = offset.clamp(0.0, (file_len - MIN_CLIP_LEN).max(0.0));
        c.start = start;
        c.length = length
            .min(file_len - c.offset)
            .max(MIN_CLIP_LEN.min(file_len));
        c.fade_in = c.fade_in.min(c.length);
        c.fade_out = c.fade_out.min(c.length - c.fade_in);
        self.place_clip(ti, c);
        Ok(())
    }

    pub fn set_fades(&mut self, clip_id: u32, fade_in: f64, fade_out: f64) -> Result<(), TxError> {
        if !fade_in.is_finite() || fade_in < 0.0 || !fade_out.is_finite() || fade_out < 0.0 {
            return Err(TxError::Daw(
                "fadeIn and fadeOut must be finite numbers >= 0".into(),
            ));
        }
        let (ti, ci) = self.find_unlocked_clip(clip_id)?;
        self.record_mutation(
            true,
            "set_fades",
            format!("clip:{clip_id}"),
            json!({ "fadeIn": fade_in, "fadeOut": fade_out }),
        )?;
        let c = &mut self.tracks[ti].clips[ci];
        c.fade_in = fade_in.clamp(0.0, c.length);
        c.fade_out = fade_out.clamp(0.0, c.length - c.fade_in);
        Ok(())
    }

    pub fn set_pitch(&mut self, clip_id: u32, transpose: i32, detune: i32) -> Result<(), TxError> {
        let (ti, ci) = self.find_unlocked_clip(clip_id)?;
        if self.tracks[ti].clips[ci].is_midi() {
            return Err(TxError::Daw("only audio clips have pitch transpose/detune; use clip.transposeNotes(semitones) for MIDI clips".into()));
        }
        let (t, d) = (
            transpose.clamp(*TRANSPOSE.start(), *TRANSPOSE.end()),
            detune.clamp(*DETUNE.start(), *DETUNE.end()),
        );
        self.record_mutation(
            true,
            "set_pitch",
            format!("clip:{clip_id}"),
            json!({ "transpose": t, "detune": d }),
        )?;
        let c = &mut self.tracks[ti].clips[ci];
        (c.transpose, c.detune) = (t, d);
        Ok(())
    }

    pub fn split_clips(&mut self, ids: &[u32], at: f64) -> Result<Vec<u32>, TxError> {
        if !at.is_finite() || at <= 0.0 {
            return Err(TxError::Daw(
                "split beat `at` must be a positive finite number".into(),
            ));
        }
        let tempo = self.transport.tempo;
        let mut out_ids = Vec::new();
        for &id in ids {
            let (ti, ci) = self.find_unlocked_clip(id)?;
            out_ids.push(id);
            let c = &self.tracks[ti].clips[ci];
            if !(c.start < at && at < c.end(tempo)) {
                continue;
            }
            let cut = c.units(at - c.start, tempo);
            let new_id = self.next_clip + 1;
            self.record_mutation(
                true,
                "split_clip",
                format!("clip:{id}"),
                json!({ "at": at, "rightClip": new_id }),
            )?;
            self.next_clip = new_id;
            let c = &mut self.tracks[ti].clips[ci];
            let mut right = c.clone();
            c.length = cut;
            c.fade_out = 0.0;
            c.fade_in = c.fade_in.min(cut);
            right.id = new_id;
            right.start = at;
            right.offset += cut;
            right.length -= cut;
            right.fade_in = 0.0;
            right.fade_out = right.fade_out.min(right.length);
            self.tracks[ti].clips.insert(ci + 1, right);
            out_ids.push(new_id);
        }
        Ok(out_ids)
    }

    pub fn duplicate_clips(&mut self, ids: &[u32]) -> Result<Vec<u32>, TxError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let tempo = self.transport.tempo;
        let mut found = Vec::new();
        for &id in ids {
            let (ti, ci) = self.find_unlocked_clip(id)?;
            found.push((ti, self.tracks[ti].clips[ci].clone()));
        }
        let Some(first) = found.iter().map(|(_, c)| c.start).reduce(f64::min) else {
            return Ok(Vec::new());
        };
        let last = found
            .iter()
            .map(|(_, c)| c.end(tempo))
            .fold(first, f64::max);
        let mut created = Vec::with_capacity(found.len());
        for (ti, mut c) in found {
            let new_id = self.next_clip + 1;
            self.record_mutation(
                true,
                "duplicate_clip",
                format!("clip:{new_id}"),
                json!({ "from": c.id, "id": new_id }),
            )?;
            self.next_clip = new_id;
            c.id = new_id;
            c.start += last - first;
            created.push(new_id);
            self.place_clip(ti, c);
        }
        Ok(created)
    }

    pub fn delete_clips(&mut self, ids: &[u32]) -> Result<(), TxError> {
        for &id in ids {
            let (ti, ci) = self.find_unlocked_clip(id)?;
            self.record_mutation(
                true,
                "delete_clip",
                format!("clip:{id}"),
                json!({ "id": id }),
            )?;
            self.tracks[ti].clips.remove(ci);
        }
        Ok(())
    }

    pub fn crossfade_clips(&mut self, ids: &[u32]) -> Result<(), TxError> {
        let mut any = false;
        let tempo = self.transport.tempo;
        for &id in ids {
            let (ti, ci) = self.find_unlocked_clip(id)?;
            let t = &self.tracks[ti];
            let a = &t.clips[ci];
            if a.is_midi() {
                continue;
            }
            let end = a.end(tempo);
            let Some(bi) = t
                .clips
                .iter()
                .position(|c| c.id != id && ((c.start - end) * 60.0 / tempo).abs() < TOUCH_S)
            else {
                continue;
            };
            let b = &t.clips[bi];
            let a_spare = self
                .media_seconds
                .get(&a.file)
                .map_or(f64::MAX, |s| s - a.offset - a.length);
            let half = (CROSSFADE_S / 2.0)
                .min(a_spare.max(0.0))
                .min(b.offset)
                .min(a.length / 2.0)
                .min(b.length / 2.0);
            any = true;
            if half <= 0.0 {
                continue;
            }
            self.record_mutation(
                true,
                "crossfade",
                format!("clip:{id}"),
                json!({ "next": b.id }),
            )?;
            let half_beats = half * tempo / 60.0;
            let t = &mut self.tracks[ti];
            let a = &mut t.clips[ci];
            a.length += half;
            a.fade_out = 2.0 * half;
            a.fade_in = a.fade_in.min(a.length - a.fade_out);
            let b = &mut t.clips[bi];
            b.start -= half_beats;
            b.offset -= half;
            b.length += half;
            b.fade_in = 2.0 * half;
            b.fade_out = b.fade_out.min(b.length - b.fade_in);
        }
        if !any {
            return Err(TxError::Daw(
                "select an audio clip that another audio clip follows directly".into(),
            ));
        }
        Ok(())
    }

    pub fn add_plugin(&mut self, track_id: u32, query: &str) -> Result<u32, TxError> {
        let ti = self
            .find_track_index(track_id)
            .ok_or_else(|| TxError::Daw(format!("no track {track_id}")))?;
        if self.tracks[ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        if self.tracks[ti].split_instrument().is_some() {
            return Err(TxError::Daw("add effects to the receiving audio tracks while the instrument has separate outputs".into()));
        }
        let info = self.resolve_catalog_plugin(query)?;
        let uid = self.next;
        self.record_mutation(
            true,
            "add_plugin",
            format!("plugin:{uid}"),
            json!({ "uid": uid, "track": track_id, "plugin": info.id, "name": info.name }),
        )?;
        self.next += 1;
        self.tracks[ti].inserts.push(Insert {
            uid,
            stereo_outputs: 1,
            plugin: info.id,
            name: info.name,
            vendor: info.vendor,
            bypass: false,
            state: Default::default(),
            values: Default::default(),
            automation: Default::default(),
            mpe_bend: MPE_BEND,
        });
        Ok(uid)
    }

    pub fn remove_plugin(&mut self, uid: u32) -> Result<(), TxError> {
        let (ti, _) = self
            .find_plugin_pos(uid)
            .ok_or_else(|| TxError::Daw(format!("no plugin insert {uid}")))?;
        if self.tracks[ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        self.record_mutation(
            true,
            "remove_plugin",
            format!("plugin:{uid}"),
            json!({ "uid": uid }),
        )?;
        for t in &mut self.tracks {
            if t.plugin_input.is_some_and(|p| p.insert == uid)
                || t.parked_plugin_input.is_some_and(|p| p.input.insert == uid)
            {
                t.disconnect_plugin_input();
            }
            if t.inserts.iter().any(|i| i.uid == uid) {
                t.inserts.retain(|i| i.uid != uid);
            }
            let belongs = |p: Param| matches!(p, Param::Plugin { insert, .. } if insert == uid);
            if t.automation.iter().any(|e| belongs(e.param)) {
                t.automation.retain(|e| !belongs(e.param));
            }
            if t.lanes.iter().copied().any(belongs) {
                t.lanes.retain(|p| !belongs(*p));
            }
        }
        self.presets.retain(|(u, _)| *u != uid);
        self.plugin_params.retain(|(u, _, _)| *u != uid);
        Ok(())
    }

    pub fn set_plugin_bypass(&mut self, uid: u32, bypass: bool) -> Result<(), TxError> {
        let (ti, ii) = self
            .find_plugin_pos(uid)
            .ok_or_else(|| TxError::Daw(format!("no plugin insert {uid}")))?;
        if self.tracks[ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        self.record_mutation(
            true,
            "set_plugin_bypass",
            format!("plugin:{uid}"),
            json!({ "bypass": bypass }),
        )?;
        self.tracks[ti].inserts[ii].bypass = bypass;
        Ok(())
    }

    pub fn set_plugin_param(
        &mut self,
        uid: u32,
        index: u32,
        normalized: f64,
    ) -> Result<(), TxError> {
        if !normalized.is_finite() {
            return Err(TxError::Daw(
                "plugin parameter value must be a finite number in 0..=1".into(),
            ));
        }
        let (ti, _) = self
            .find_plugin_pos(uid)
            .ok_or_else(|| TxError::Daw(format!("no plugin insert {uid}")))?;
        if self.tracks[ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        let clamped = normalized.clamp(0.0, 1.0);
        self.record_mutation(
            false,
            "set_plugin_param",
            format!("plugin:{uid}"),
            json!({ "index": index, "value": clamped }),
        )?;
        self.plugin_params.push((uid, index, clamped));
        Ok(())
    }

    pub fn set_plugin_preset(&mut self, uid: u32, index: usize) -> Result<(), TxError> {
        let (ti, _) = self
            .find_plugin_pos(uid)
            .ok_or_else(|| TxError::Daw(format!("no plugin insert {uid}")))?;
        if self.tracks[ti].frozen.is_some() {
            return Err(TxError::Daw(FROZEN.into()));
        }
        self.record_mutation(
            false,
            "set_plugin_preset",
            format!("plugin:{uid}"),
            json!({ "preset": index }),
        )?;
        self.presets.push((uid, index));
        Ok(())
    }

    /// Set or clear an automation envelope on `track_id`. Input `raw_points` are
    /// `(beat, natural_value, curve)` where natural values are:
    /// - `Volume`: dB (`-70..+6`)
    /// - `Pan`: `-1..+1`
    /// - `Send(ret)`: dB (`-70..0`)
    /// - `Plugin`: normalized `0..1`
    pub fn set_automation(
        &mut self,
        track_id: u32,
        param: Param,
        raw_points: Vec<(f64, f32, f32)>,
    ) -> Result<(), TxError> {
        let ti = self
            .find_track_index(track_id)
            .ok_or_else(|| TxError::Daw(format!("no track {track_id}")))?;
        match param {
            Param::Send(ret_id) => {
                let ri = self
                    .find_track_index(ret_id)
                    .ok_or_else(|| TxError::Daw(format!("no return track {ret_id}")))?;
                if !self.tracks[ri].is_return() {
                    return Err(TxError::Daw(format!(
                        "track {ret_id} is not a return track"
                    )));
                }
                if self.tracks[ti].is_return() && ri <= ti {
                    return Err(TxError::Daw(
                        "a return track can only automate sends to later returns".into(),
                    ));
                }
            }
            Param::Plugin { insert, .. } => {
                if !self.tracks[ti].inserts.iter().any(|i| i.uid == insert) {
                    return Err(TxError::Daw(format!(
                        "plugin insert {insert} is not on track {track_id}"
                    )));
                }
            }
            Param::Volume | Param::Pan => {}
        }
        let mut points = Vec::with_capacity(raw_points.len());
        for (beat, val, curve) in raw_points {
            if !beat.is_finite() || beat < 0.0 || !val.is_finite() || !curve.is_finite() {
                return Err(TxError::Daw(
                    "automation points require finite beat (>= 0), value, and curve (-1..1)".into(),
                ));
            }
            let norm = match param {
                Param::Volume => automation::volume_norm(val),
                Param::Pan => automation::pan_norm(val),
                Param::Send(_) => automation::send_norm(val),
                Param::Plugin { .. } => val.clamp(0.0, 1.0),
            };
            points.push(Bp {
                beat,
                value: norm,
                curve: curve.clamp(-1.0, 1.0),
            });
        }
        self.record_mutation(
            true,
            "set_automation",
            format!("track:{track_id}"),
            json!({ "param": describe_param(param), "points": points.len() }),
        )?;
        let t = &mut self.tracks[ti];
        let e = t.envelope_mut(param);
        e.points = points;
        e.enabled = true;
        e.tidy();
        if e.points.is_empty() {
            t.automation.retain(|e| e.param != param);
        } else if !t.lanes.contains(&param) {
            t.lanes.push(param);
        }
        Ok(())
    }
}

pub fn describe_param(p: Param) -> String {
    match p {
        Param::Volume => "volume".into(),
        Param::Pan => "pan".into(),
        Param::Send(r) => format!("send:{r}"),
        Param::Plugin { insert, index } => format!("plugin:{insert}:{index}"),
    }
}

pub fn natural_from_norm(p: Param, norm: f32) -> f64 {
    match p {
        Param::Volume => f64::from(automation::volume_db(norm)),
        Param::Pan => f64::from(automation::pan_value(norm)),
        Param::Send(_) => f64::from(automation::send_db(norm)),
        Param::Plugin { .. } => f64::from(norm),
    }
}

fn tidy_notes(mut notes: Vec<Note>) -> Vec<Note> {
    notes.retain(|n| {
        n.len.is_finite()
            && n.len > 0.0
            && n.beat.is_finite()
            && n.beat >= 0.0
            && n.key <= 127
            && n.velocity.is_finite()
    });
    for n in &mut notes {
        n.velocity = n.velocity.clamp(0.0, 1.0);
    }
    notes.sort_by(|a, b| a.beat.total_cmp(&b.beat).then(a.key.cmp(&b.key)));
    notes
}

fn tidy_expression(mut expr: Vec<Expr>) -> Vec<Expr> {
    expr.retain(|x| x.beat.is_finite() && x.beat >= 0.0 && x.value.is_finite());
    for x in &mut expr {
        let lo = if x.kind == ExprKind::PitchBend {
            -1.0
        } else {
            0.0
        };
        x.value = x.value.clamp(lo, 1.0);
    }
    expr.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    expr
}
