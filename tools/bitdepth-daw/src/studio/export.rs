//! Export, bounce in place and freeze from the studio's side.
//!
//! A render takes the rig out of the studio for its length (so nothing
//! else reaches the engine: edits still save, and the graph catches up
//! when the rig comes back), borrows the engine from the device, and
//! renders on its own thread. When it is done the rig returns, the live
//! graph is submitted, and only then does the engine go back to the
//! device, so the render's taps never run in real time.
//!
//! * Export writes Main and/or a dry stem per track (see `export`).
//! * Bounce in place renders a track after its plugins, before its fader,
//!   over its clips (plus the tail), and replaces its clips with that
//!   render and drops its plugins; a MIDI track's render goes to a new
//!   audio track and the original is muted. One undo step.
//! * Freeze renders the same and plays it instead of the chain: the
//!   plugins stay loaded but parked (no CPU), and the track's clips and
//!   plugins are locked until it is unfrozen.
//! * A group bounces after its own plugins, over all its tracks' clips,
//!   to a new audio track beside it (the group is muted), and freezing a
//!   group freezes the tracks in it (as in Ableton).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{ActivityEvent, Shared, Studio};
use crate::export::{
    self, Job, Mixdown, Options, Outcome, Plan, Point, RenderError, RenderKind, Take, Taps,
};
use crate::media;
use crate::session::{Clip, Kind, Track};

/// The longest tail rendered after a song or a bounced track, seconds.
const TAIL_S: f64 = 10.0;
/// Frames per render block when a UAD-2 plug-in is heard: their DSP runs on
/// the interface, and renders through them slow down with larger blocks
/// (measured on an Apollo: 64 fastest; 32 +13%, 128 +17%, 1024 +50%).
const UAD_BLOCK: usize = 64;
/// Why editing a frozen track is refused.
pub const FROZEN: &str = "the track is frozen: unfreeze it to edit";

/// What the render thread is handed: the rig and its engine, the taps
/// in the render graph and how far each lags the timeline, the rate.
struct Lent {
    rig: crate::rig::Rig,
    engine: Box<bitdepth_engine::AudioEngine>,
    taps: Taps,
    latency: Vec<u32>,
    rate: f64,
}

/// What a render's recordings become.
enum Then {
    Export {
        options: Options,
        folder: PathBuf,
        project: String,
        stems: Vec<String>,
    },
    Bounce {
        track: u32,
        start: f64,
    },
    /// Freeze `tracks`, all rendered in one pass from `start` beats.
    Freeze {
        tracks: Vec<u32>,
        start: f64,
    },
}

impl Studio {
    /// Whether track `id` is frozen (its clips and plugins locked).
    pub(super) fn frozen(&self, id: u32) -> bool {
        self.session
            .tracks
            .iter()
            .any(|t| t.id == id && t.frozen.is_some())
    }

    /// Start rendering `points` from `from` seconds per `plan`; the result
    /// goes to `then` on the render thread.
    fn begin_render(
        &mut self,
        st: &Shared,
        what: RenderKind,
        points: Vec<Point>,
        from: f64,
        plan: Plan,
        then: Then,
    ) -> Result<Arc<Job>, String> {
        // Playback stops for a render; a take, a capture or another render does not.
        self.check(ActivityEvent::Render)
            .map_err(|c| c.reason.to_string())?;
        if self.scan.as_ref().is_some_and(|r| r.running) {
            return Err("wait for the connection scan to finish".into());
        }
        if self.dirty.has(super::DirtyFlags::PLUGINS) {
            return Err("plugins are still loading: try again in a moment".into());
        }
        // A pitched clip still rendering would be missing from the render.
        if self
            .session
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .any(|c| {
                c.pitch_cents() != 0
                    && self.media.contains_key(&c.file)
                    && !self.media.contains_key(c.source().as_ref())
            })
        {
            return Err("pitched clips are still rendering: try again in a moment".into());
        }
        // The thread first: if it cannot start, nothing has been taken.
        let (tx, rx) = std::sync::mpsc::channel::<Lent>();
        let job = Job::new(what);
        let (shared, j, dir) = (st.clone(), job.clone(), self.dir.clone());
        std::thread::Builder::new()
            .name("bitdepth-render".into())
            .spawn(move || {
                let Ok(Lent {
                    rig,
                    mut engine,
                    taps,
                    latency,
                    rate,
                }) = rx.recv()
                else {
                    return;
                };
                // The engine is ours, not the device's: a clip chunk not
                // streamed in yet is read on the spot.
                media::stream::set_offline(true);
                let recs = export::render::run(&mut engine, &taps.made, &latency, plan, &j);
                media::stream::set_offline(false);
                crate::studio::lock(&shared).resume(rig, engine);
                let r = recs.and_then(|recs| {
                    finish(&shared, &dir, then, &taps, recs, rate).map_err(RenderError::from)
                });
                // A cancel is the user's choice, not a failure to report.
                if let Err(RenderError::Failed(e)) = &r {
                    crate::studio::lock(&shared).notices.fail(
                        super::notice::Domain::Render,
                        format!("{} failed: {e}", what.as_str()),
                    );
                }
                j.finish(r);
                super::lock(&shared).notify();
            })
            .map_err(|e| format!("could not start the render: {e}"))?;
        if self.activity.is_playing() {
            self.halt();
        }
        let io = self.io();
        let mut rig = self
            .rig
            .take()
            .ok_or("no audio device: pick one in Audio settings (⌘,)")?;
        let rate = rig.status().sample_rate;
        let engine = match rig.lend() {
            Ok(e) => e,
            Err(e) => {
                self.rig = Some(rig);
                return Err(e);
            }
        };
        let mut taps = Taps::new(points);
        if let Err(e) = rig.rebuild(
            &self.session.tracks,
            self.session.main_db,
            &self.session.transport,
            &self.media,
            &io,
            &mut HashMap::new(),
            Some(&mut taps),
        ) {
            rig.restore(engine);
            self.rig = Some(rig);
            return Err(e);
        }
        rig.set_loop(None);
        rig.stop(from);
        rig.play();
        let latency: Vec<u32> = taps.made.iter().map(|t| rig.arrival(t.node)).collect();
        self.job = Some(job.clone());
        self.apply_checked(ActivityEvent::Render);
        self.notices.clear(super::notice::Domain::Render);
        if let Err(std::sync::mpsc::SendError(back)) = tx.send(Lent {
            rig,
            engine,
            taps,
            latency,
            rate,
        }) {
            self.resume(back.rig, back.engine);
            return Err("the render thread stopped before it began".into());
        }
        Ok(job)
    }

    /// Take the rig back after a render: the live graph first, then the
    /// engine returns to the device.
    fn resume(&mut self, rig: crate::rig::Rig, engine: Box<bitdepth_engine::AudioEngine>) {
        self.rig = Some(rig);
        if self.activity.is_rendering() {
            self.apply_checked(ActivityEvent::Finished);
        }
        self.notify();
        self.sync_transport();
        self.rebuild();
        self.push_faders();
        let start = self.session.transport.seconds(self.session.transport.start);
        if let Some(rig) = self.rig.as_mut() {
            rig.stop(start);
            rig.restore(engine);
        }
    }

    /// Write `rec` (stereo) as a new float WAV named `<stem>-<n>.wav` in the project.
    fn add_render(&mut self, dir: &Path, stem: &str, rec: &Take) -> Result<String, String> {
        let file = (1..)
            .map(|n| format!("{stem}-{n}.wav"))
            .find(|f| !dir.join(f).exists())
            .unwrap_or_default();
        let rate = self
            .rig
            .as_ref()
            .map_or(48_000.0, |r| r.status().sample_rate);
        rec.write_wav(&dir.join(&file), rate as u32, export::Format::Float32, 1.0)?;
        let m = media::load(dir, &file)?;
        Arc::make_mut(&mut self.media).insert(file.clone(), m);
        Ok(file)
    }

    /// Replace track `id`'s clips with the render in `file` (starting at
    /// `start` beats) and drop its plugins; a MIDI track's render goes to a
    /// new audio track below it instead and the original is muted.
    pub(super) fn apply_bounce(&mut self, id: u32, file: String, start: f64) -> Result<(), String> {
        let ti = self
            .session
            .tracks
            .iter()
            .position(|t| t.id == id)
            .ok_or("the track is gone")?;
        let length = self.media.get(&file).map_or(0.0, |m| m.seconds);
        self.checkpoint("Bounce track", None);
        self.session.next_clip += 1;
        let t = &self.session.tracks[ti];
        let clip = Clip {
            id: self.session.next_clip,
            name: format!("{} (bounced)", t.name),
            file,
            start,
            offset: 0.0,
            length,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        if t.kind == Kind::Midi || t.is_group() {
            let at = if t.is_group() {
                crate::session::groups::subtree_end(&self.session.tracks, ti)
            } else {
                ti + 1
            };
            let mut b = Track::new(
                self.session.next,
                Kind::Audio,
                format!("{} (bounced)", t.name),
            );
            self.session.next += 1;
            (
                b.volume_db,
                b.pan,
                b.sends,
                b.output,
                b.group,
                b.prior_output,
            ) = (
                t.volume_db,
                t.pan,
                t.sends.clone(),
                t.output.clone(),
                t.group,
                t.prior_output.clone(),
            );
            b.clips = vec![clip].into();
            self.session.tracks[ti].mute = true;
            self.selected = Some(b.id);
            self.session.tracks.insert(at, b);
        } else {
            let t = &mut self.session.tracks[ti];
            let uids: Vec<u32> = t.inserts.drain(..).map(|i| i.uid).collect();
            t.automation.retain(|e| !matches!(e.param, crate::automation::Param::Plugin { insert, .. } if uids.contains(&insert)));
            t.lanes.retain(|p| !matches!(p, crate::automation::Param::Plugin { insert, .. } if uids.contains(insert)));
            t.clips = vec![clip].into();
            t.frozen = None;
            t.frozen_start = None;
            if t.plugin_input.is_some() {
                t.disconnect_plugin_input();
            }
        }
        self.save();
        self.rebuild();
        self.push_faders();
        Ok(())
    }

    /// Freeze track `id` with the render in `file`, or unfreeze it (`None`).
    pub(super) fn apply_freeze(
        &mut self,
        id: u32,
        file: Option<String>,
        start: Option<f64>,
    ) -> Result<(), String> {
        let ti = self
            .session
            .tracks
            .iter()
            .position(|t| t.id == id)
            .ok_or("the track is gone")?;
        self.checkpoint(
            if file.is_some() {
                "Freeze track"
            } else {
                "Unfreeze track"
            },
            None,
        );
        self.session.tracks[ti].frozen_start = start;
        self.session.tracks[ti].frozen = file;
        self.save();
        self.rebuild();
        self.push_faders();
        Ok(())
    }

    /// Render track `id` after its plugins, over its clips plus the tail.
    fn render_track(
        &mut self,
        st: &Shared,
        id: u32,
        what: RenderKind,
        then: impl FnOnce(f64) -> Then,
    ) -> Result<Arc<Job>, String> {
        self.render_tracks(st, &[id], what, then)
    }

    /// Render `ids` after their plugins in one pass, over all their clips
    /// plus the tail: the engine runs their chains side by side.
    fn render_tracks(
        &mut self,
        st: &Shared,
        ids: &[u32],
        what: RenderKind,
        then: impl FnOnce(f64) -> Then,
    ) -> Result<Arc<Job>, String> {
        let mut heard = Vec::new();
        let mut span: Option<(f64, f64)> = None;
        for &id in ids {
            let (t, playing) = self.renderable(id)?;
            // A group renders over everything in it.
            let parts = if t.is_group() {
                heard.push(t);
                self.group_parts(id)
            } else {
                vec![(t, playing)]
            };
            let mut any = false;
            for (t, playing) in parts {
                if let Some((a, b)) = export::track_span(playing, self.session.transport.tempo) {
                    span = Some(span.map_or((a, b), |(x, y)| (x.min(a), y.max(b))));
                    any = true;
                }
                heard.extend([t, playing]);
            }
            if !any {
                return Err(if t.is_group() {
                    "the group has no clips to render".into()
                } else {
                    "the track has no clips to render".into()
                });
            }
        }
        let (a, b) = span.ok_or("no track to render")?;
        let rate = self
            .rig
            .as_ref()
            .ok_or("no audio device: pick one in Audio settings (⌘,)")?
            .status()
            .sample_rate;
        let plan = Plan {
            frames: ((b - a) * rate).round() as u64,
            tail: (TAIL_S * rate) as u64,
            block: render_block(heard),
        };
        let start = a * self.session.transport.tempo / 60.0;
        self.begin_render(
            st,
            what,
            ids.iter().map(|&id| Point::Chain(id)).collect(),
            a,
            plan,
            then(start),
        )
    }

    /// The renderable tracks inside group `id` (see [`Self::renderable`]).
    fn group_parts(&self, id: u32) -> Vec<(&Track, &Track)> {
        let span = crate::session::groups::subtree(&self.session.tracks, id).unwrap_or(0..0);
        self.session.tracks[span]
            .iter()
            .skip(1)
            .filter(|d| !d.is_group())
            .filter_map(|d| self.renderable(d.id).ok())
            .collect()
    }

    /// Track `id` and the track whose clips it plays (itself, or the
    /// instrument feeding it), if it can be rendered after its plugins.
    fn renderable(&self, id: u32) -> Result<(&Track, &Track), String> {
        let t = self
            .session
            .tracks
            .iter()
            .find(|t| t.id == id)
            .ok_or("no such track")?;
        if t.is_return() {
            return Err("a return has no clips to render".into());
        }
        if t.kind == Kind::Midi && t.inserts.is_empty() {
            return Err("the MIDI track has no instrument".into());
        }
        if t.parked_plugin_input.is_some() {
            return Err("Reconnect this instrument output before rendering the channel".into());
        }
        if t.split_instrument().is_some() {
            return Err("Freeze or bounce the receiving audio tracks to keep the instrument's outputs separate".into());
        }
        let playing = if t.hears_plugin_input(false) {
            let input = t.plugin_input.unwrap();
            self.session
                .tracks
                .iter()
                .find(|s| {
                    s.id == input.track
                        && s.split_instrument()
                            .is_some_and(|i| i.uid == input.insert && input.bus < i.stereo_outputs)
                })
                .ok_or("The instrument source is unavailable")?
        } else {
            t
        };
        Ok((t, playing))
    }
}

/// Frames per block for a render that hears `tracks`: the engine's large
/// render block, or `UAD_BLOCK` if any of them plays through an active
/// UAD-2 plug-in.
fn render_block<'a>(tracks: impl IntoIterator<Item = &'a Track>) -> usize {
    let uad = |t: &Track| {
        t.inserts.iter().any(|i| {
            !i.bypass
                && (i.vendor.contains("Universal Audio")
                    || i.plugin.contains("/Universal Audio/")
                    || i.name.starts_with("UAD "))
        })
    };
    if tracks.into_iter().any(uad) {
        UAD_BLOCK
    } else {
        bitdepth_engine::RENDER_BLOCK
    }
}

/// The studio, if `dir` is still the open project.
fn same_project<'a>(st: &'a Shared, dir: &Path) -> Result<super::StudioGuard<'a>, String> {
    let s = crate::studio::lock(st);
    if s.dir == dir {
        Ok(s)
    } else {
        Err("another project was opened during the render".into())
    }
}

/// Turn a render's recordings into files (and session changes).
fn finish(
    st: &Shared,
    dir: &Path,
    then: Then,
    taps: &Taps,
    recs: Vec<Take>,
    rate: f64,
) -> Result<Outcome, String> {
    let mut by_point: Vec<(Point, Take)> = taps.made.iter().map(|t| t.point).zip(recs).collect();
    let mut take = |p: Point| {
        by_point
            .iter()
            .position(|(q, _)| *q == p)
            .map(|i| by_point.swap_remove(i).1)
    };
    match then {
        Then::Export {
            options,
            folder,
            project,
            stems,
        } => {
            let main = take(if options.master {
                Point::Main
            } else {
                Point::MainDry
            })
            .ok_or("the mixdown was not rendered")?;
            let order: Vec<u32> = taps
                .made
                .iter()
                .filter_map(|t| {
                    if let Point::Stem(id) = t.point {
                        Some(id)
                    } else {
                        None
                    }
                })
                .collect();
            let stems_to_main_order = order.clone();
            let stems = order
                .into_iter()
                .zip(stems)
                .filter_map(|(id, name)| Some((name, take(Point::Stem(id))?)))
                .collect();
            let session = same_project(st, dir)?;
            let io = session.io();
            let stem_metadata = stems_to_main_order
                .iter()
                .map(|id| {
                    let track = session.session.tracks.iter().find(|t| t.id == *id)?;
                    Some(export::StemMetadata {
                        id: track.id,
                        kind: match track.kind {
                            crate::session::Kind::Audio => "audio",
                            crate::session::Kind::Midi => "midi",
                            crate::session::Kind::Group => "group",
                            crate::session::Kind::Return => "return",
                        },
                        parent_group: track.group,
                        feeds_main: track.group.is_none()
                            && track.output.as_deref().and_then(|n| io.output(n)).is_none(),
                    })
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("a stem's track disappeared during export")?;
            let tempo = session.session.transport.tempo;
            let start_beat = match options.range {
                export::Range::Song => 0.0,
                export::Range::Loop => session.session.transport.loop_start,
                export::Range::Beats(a, _) => a,
            };
            export::deliver(
                Mixdown {
                    main,
                    stems,
                    stem_metadata,
                    tempo,
                    start_beat,
                    time_signature: (session.session.transport.num, session.session.transport.den),
                },
                &options,
                &folder,
                &project,
                rate,
            )
        }
        Then::Bounce { track, start } => {
            let rec = take(Point::Chain(track)).ok_or("the track was not rendered")?;
            let mut s = same_project(st, dir)?;
            let file = s.add_render(dir, &format!("bounce-{track}"), &rec)?;
            s.apply_bounce(track, file.clone(), start)?;
            Ok(Outcome {
                files: vec![dir.join(file)],
                loudness: None,
            })
        }
        Then::Freeze { tracks, start } => {
            let mut files = Vec::new();
            for track in tracks {
                let rec = take(Point::Chain(track)).ok_or("the track was not rendered")?;
                // Written without the studio held: a long freeze file takes a while.
                let file = (1..)
                    .map(|n| format!("freeze-{track}-{n}.wav"))
                    .find(|f| !dir.join(f).exists())
                    .unwrap_or_default();
                rec.write_sparse_wav(&dir.join(&file), rate as u32)?;
                let m = media::load(dir, &file)?;
                let mut s = same_project(st, dir)?;
                Arc::make_mut(&mut s.media).insert(file.clone(), m);
                s.apply_freeze(track, Some(file.clone()), Some(start))?;
                files.push(dir.join(file));
            }
            Ok(Outcome {
                files,
                loudness: None,
            })
        }
    }
}

/// Export the session per `options` (in the background).
pub fn export(st: &Shared, options: Options) -> Result<Arc<Job>, String> {
    let mut s = crate::studio::lock(st);
    let rate = s
        .rig
        .as_ref()
        .ok_or("no audio device: pick one in Audio settings (⌘,)")?
        .status()
        .sample_rate;
    let (a, b) = export::range_seconds(options.range, &s.session.transport, &s.session.tracks)?;
    let tail = if options.range == export::Range::Song {
        (TAIL_S * rate) as u64
    } else {
        0
    };
    let plan = Plan {
        frames: ((b - a) * rate).round() as u64,
        tail,
        block: render_block(s.session.tracks.iter().filter(|t| !t.mute)),
    };
    let mut points = vec![Point::Main];
    if !options.master {
        points.push(Point::MainDry);
    }
    let mut stems = Vec::new();
    if options.stems {
        for t in &s.session.tracks {
            points.push(Point::Stem(t.id));
            stems.push(t.name.clone());
        }
    }
    let folder = options
        .folder
        .clone()
        .unwrap_or_else(|| s.dir.join("Exports"));
    let project = s
        .dir
        .file_name()
        .map_or("Bitdepth".into(), |n| n.to_string_lossy().into_owned());
    s.begin_render(
        st,
        RenderKind::Export,
        points,
        a,
        plan,
        Then::Export {
            options,
            folder,
            project,
            stems,
        },
    )
}

/// Write a type-1 MIDI file from a session snapshot without rendering audio.
pub fn export_midi(
    st: &Shared,
    file: Option<PathBuf>,
) -> Result<(PathBuf, export::smf::Report), String> {
    let (session, dir) = {
        let s = crate::studio::lock(st);
        (s.session.clone(), s.dir.clone())
    };
    let (bytes, report) = export::smf::encode(&session);
    if report.tracks == 0 {
        return Err("no MIDI tracks".into());
    }
    let file = file.unwrap_or_else(|| {
        let name = dir
            .file_name()
            .map_or("Bitdepth".into(), |n| n.to_string_lossy());
        dir.join("Exports").join(format!("{name}.mid"))
    });
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not make {}: {e}", parent.display()))?;
    }
    std::fs::write(&file, bytes).map_err(|e| format!("could not write {}: {e}", file.display()))?;
    Ok((file, report))
}

/// Bounce track `id` in place (in the background).
pub fn bounce(st: &Shared, id: u32) -> Result<Arc<Job>, String> {
    crate::studio::lock(st).render_track(st, id, RenderKind::Bounce, |start| Then::Bounce {
        track: id,
        start,
    })
}

/// Freeze track `id` (in the background), or unfreeze it (at once: `None`).
pub fn freeze(st: &Shared, id: u32, on: bool) -> Result<Option<Arc<Job>>, String> {
    freeze_many(st, &[id], on)
}

/// Freeze tracks `ids` in one render (their chains run side by side, so
/// several freeze in about the time the longest takes), or unfreeze them
/// (at once: `None`). Tracks already as asked are left alone.
pub fn freeze_many(st: &Shared, ids: &[u32], on: bool) -> Result<Option<Arc<Job>>, String> {
    let mut s = crate::studio::lock(st);
    let mut todo: Vec<u32> = Vec::new();
    for &id in ids {
        // A group freezes (and unfreezes) the tracks in it that can be.
        let tempo = s.session.transport.tempo;
        let each: Vec<u32> = if s.session.tracks.iter().any(|t| t.id == id && t.is_group()) {
            s.group_parts(id)
                .into_iter()
                .filter(|(_, playing)| !on || export::track_span(playing, tempo).is_some())
                .map(|(t, _)| t.id)
                .collect()
        } else {
            vec![id]
        };
        for id in each {
            if s.frozen(id) != on && !todo.contains(&id) {
                todo.push(id);
            }
        }
    }
    if todo.is_empty() {
        return Ok(None);
    }
    if !on {
        for id in todo {
            s.apply_freeze(id, None, None)?;
        }
        return Ok(None);
    }
    s.render_tracks(st, &todo, RenderKind::Freeze, |start| Then::Freeze {
        tracks: todo.clone(),
        start,
    })
    .map(Some)
}

/// The last render started (running or finished).
pub fn job(st: &Shared) -> Option<Arc<Job>> {
    crate::studio::lock(st).job.clone()
}

/// Stop the running render (nothing is written).
pub fn cancel_render(st: &Shared) {
    if let Some(j) = job(st) {
        j.cancel();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::automation::{Envelope, Param};
    use crate::session::Insert;

    #[test]
    fn renders_through_an_active_uad_plugin_use_small_blocks() {
        let insert = |vendor: &str, bypass: bool| Insert {
            uid: 1,
            stereo_outputs: 1,
            plugin: "x".into(),
            name: "Comp".into(),
            vendor: vendor.into(),
            bypass,
            state: Default::default(),
            values: Default::default(),
            automation: Default::default(),
            mpe_bend: crate::session::MPE_BEND,
        };
        let mut t = Track::new(1, Kind::Audio, String::new());
        t.inserts = vec![insert("Bitdepth Audio", false)];
        assert_eq!(render_block([&t]), bitdepth_engine::RENDER_BLOCK);
        t.inserts.push(insert("Universal Audio", true));
        assert_eq!(
            render_block([&t]),
            bitdepth_engine::RENDER_BLOCK,
            "a bypassed one does not count"
        );
        t.inserts[1].bypass = false;
        assert_eq!(render_block([&t]), UAD_BLOCK);
    }

    fn studio(name: &str) -> (Studio, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("bitdepth-bounce-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Studio::empty(dir.clone());
        s.session.next = 10;
        s.session.next_clip = 5;
        (s, dir)
    }

    fn clip(id: u32, start: f64) -> Clip {
        Clip {
            id,
            name: format!("c{id}"),
            file: String::new(),
            start,
            offset: 0.0,
            length: 1.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        }
    }

    /// Half a second of a 0.5 DC "render" (at 48 kHz, with no device).
    fn render() -> Take {
        Take::from_samples(&[vec![0.5; 24_000], vec![0.5; 24_000]])
    }

    #[test]
    fn bounce_in_place_replaces_clips_and_plugins_and_undo_restores_them() {
        let (mut s, dir) = studio("audio");
        let mut t = Track::new(1, Kind::Audio, "Gtr".into());
        t.clips = vec![clip(1, 2.0), clip(2, 6.0)].into();
        t.inserts = vec![Insert {
            uid: 7,
            stereo_outputs: 1,
            plugin: "x".into(),
            name: "Amp".into(),
            vendor: String::new(),
            bypass: false,
            state: vec![1, 2].into(),
            values: Default::default(),
            automation: Default::default(),
            mpe_bend: crate::session::MPE_BEND,
        }];
        t.automation = vec![
            Envelope::new(Param::Plugin {
                insert: 7,
                index: 0,
            }),
            Envelope::new(Param::Volume),
        ];
        s.session.tracks = vec![t].into();
        let before = s.session.tracks[0].clone();
        let file = s.add_render(&dir, "bounce-1", &render()).unwrap();
        s.apply_bounce(1, file.clone(), 2.0).unwrap();
        let t = &s.session.tracks[0];
        assert_eq!(t.clips.len(), 1);
        assert_eq!(
            (
                t.clips[0].file.as_str(),
                t.clips[0].start,
                t.clips[0].length
            ),
            (file.as_str(), 2.0, 0.5)
        );
        assert!(
            t.inserts.is_empty(),
            "the plugins are printed into the clip"
        );
        assert_eq!(
            t.automation.iter().map(|e| e.param).collect::<Vec<_>>(),
            vec![Param::Volume],
            "the plugin's automation goes with it"
        );
        assert_eq!(s.history.can_undo(), Some("Bounce track"));
        let st: Shared = Arc::new(Mutex::new(s));
        assert_eq!(
            crate::studio::undo(&st),
            Some("Bounce track"),
            "one undo step"
        );
        let s = crate::studio::lock(&st);
        assert_eq!(s.session.tracks[0].clips, before.clips);
        assert_eq!(s.session.tracks[0].inserts, before.inserts);
        assert_eq!(s.session.tracks[0].automation.len(), 2);
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bouncing_a_midi_track_makes_an_audio_track_and_mutes_the_original() {
        let (mut s, dir) = studio("midi");
        let mut t = Track::new(1, Kind::Midi, "Keys".into());
        t.clips = vec![clip(1, 0.0)].into();
        t.inserts = vec![Insert {
            uid: 7,
            stereo_outputs: 1,
            plugin: "x".into(),
            name: "Synth".into(),
            vendor: String::new(),
            bypass: false,
            state: Default::default(),
            values: Default::default(),
            automation: Default::default(),
            mpe_bend: crate::session::MPE_BEND,
        }];
        t.volume_db = -3.0;
        s.session.tracks = vec![t, Track::new(2, Kind::Return, "A".into())].into();
        let file = s.add_render(&dir, "bounce-1", &render()).unwrap();
        s.apply_bounce(1, file, 0.0).unwrap();
        let names: Vec<(&str, Kind, bool)> = s
            .session
            .tracks
            .iter()
            .map(|t| (t.name.as_str(), t.kind, t.mute))
            .collect();
        assert_eq!(
            names,
            vec![
                ("Keys", Kind::Midi, true),
                ("Keys (bounced)", Kind::Audio, false),
                ("A", Kind::Return, false)
            ]
        );
        assert_eq!(
            s.session.tracks[0].inserts.len(),
            1,
            "the original keeps its instrument"
        );
        assert_eq!(
            s.session.tracks[1].volume_db, -3.0,
            "the render is pre-fader, so the fader comes along"
        );
        let st: Shared = Arc::new(Mutex::new(s));
        crate::studio::undo(&st);
        assert_eq!(crate::studio::lock(&st).tracks().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_frozen_track_locks_its_plugins_until_unfrozen() {
        let (mut s, dir) = studio("freeze");
        let mut t = Track::new(1, Kind::Audio, "Gtr".into());
        t.clips = vec![clip(1, 0.0)].into();
        s.session.tracks = vec![t].into();
        let file = s.add_render(&dir, "freeze-1", &render()).unwrap();
        s.apply_freeze(1, Some(file), Some(0.0)).unwrap();
        let st: Shared = Arc::new(Mutex::new(s));
        assert_eq!(
            crate::studio::add_insert(&st, 1, "anything"),
            Err(FROZEN.to_string())
        );
        assert_eq!(
            freeze(&st, 1, false).map(|j| j.is_none()),
            Ok(true),
            "unfreezing needs no render"
        );
        assert!(crate::studio::lock(&st).tracks()[0].frozen.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bouncing_a_group_makes_an_audio_track_after_it_and_mutes_the_group() {
        let (mut s, dir) = studio("group");
        let mut g = Track::new(3, Kind::Group, "Drums".into());
        g.volume_db = -2.0;
        let mut kick = Track::new(1, Kind::Audio, "Kick".into());
        kick.group = Some(3);
        kick.clips = vec![clip(1, 0.0)].into();
        let mut snare = Track::new(2, Kind::Audio, "Snare".into());
        snare.group = Some(3);
        s.session.tracks = vec![g, kick, snare, Track::new(4, Kind::Audio, "Bass".into())].into();
        let (t, playing) = s.renderable(3).unwrap();
        assert_eq!((t.id, playing.id), (3, 3));
        assert_eq!(
            s.group_parts(3)
                .iter()
                .map(|(t, _)| t.id)
                .collect::<Vec<_>>(),
            [1, 2],
            "a group renders over its tracks"
        );
        let file = s.add_render(&dir, "bounce-3", &render()).unwrap();
        s.apply_bounce(3, file, 0.0).unwrap();
        let rows: Vec<(&str, Kind, bool, Option<u32>)> = s
            .session
            .tracks
            .iter()
            .map(|t| (t.name.as_str(), t.kind, t.mute, t.group))
            .collect();
        assert_eq!(
            rows,
            [
                ("Drums", Kind::Group, true, None),
                ("Kick", Kind::Audio, false, Some(3)),
                ("Snare", Kind::Audio, false, Some(3)),
                ("Drums (bounced)", Kind::Audio, false, None),
                ("Bass", Kind::Audio, false, None)
            ]
        );
        assert_eq!(
            s.session.tracks[3].volume_db, -2.0,
            "the group's fader comes along"
        );
        crate::session::groups::check(&s.session.tracks).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unfreezing_a_group_unfreezes_its_tracks() {
        let (mut s, dir) = studio("group-freeze");
        let g = Track::new(3, Kind::Group, "Drums".into());
        let mut kick = Track::new(1, Kind::Audio, "Kick".into());
        kick.group = Some(3);
        kick.clips = vec![clip(1, 0.0)].into();
        s.session.tracks = vec![g, kick].into();
        let file = s.add_render(&dir, "freeze-1", &render()).unwrap();
        s.apply_freeze(1, Some(file), Some(0.0)).unwrap();
        let st: Shared = Arc::new(Mutex::new(s));
        assert_eq!(freeze(&st, 3, false).map(|j| j.is_none()), Ok(true));
        assert!(crate::studio::lock(&st).tracks()[1].frozen.is_none());
        // Freezing it renders its tracks (here: no device to render with).
        let e = freeze(&st, 3, true).err().unwrap();
        assert!(e.contains("audio device"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
