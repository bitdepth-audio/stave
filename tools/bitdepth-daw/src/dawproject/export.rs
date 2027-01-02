//! Bloom → DAWproject: a session written as a `.dawproject`, with an
//! [`ImportReport`] of everything in it that DAWproject (or the way Bloom
//! maps onto it) cannot carry. It is the mapping [`super::import`] reads,
//! in reverse, so a project exported and imported again comes back the
//! same in everything it maps.
//!
//! - Structure: a group is a `Track` holding its tracks, with a `submix`
//!   channel; a return an `effect` channel; the main fader the `master`
//!   channel every top-level track plays to.
//! - Time: one tempo and one meter; clips are laid out in beats, audio
//!   clips' contents in seconds (so they stay where they sound).
//! - Clips: audio clips embed their file (`audio/…`), with offset and
//!   fades; MIDI clips carry their notes, per-note pitch/timbre/pressure
//!   curves and their controller, pitch-bend and pressure moves.
//! - Automation of volume, pan and sends; curved segments are written
//!   straight and reported, plugin automation is reported.
//! - Plugins: VST3 (with the component state as a `.vstpreset`), CLAP and
//!   AU by id where Bloom knows it, else by name, with their state.
//!
//! [`map`] reads only the project's audio files; [`write_file`] writes the
//! archive. Both run off the audio thread, on a session snapshot.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use bitdepth_plugins::{Format, PluginId, PluginInfo};

use super::Document;
use crate::automation::{self, Bp, Param};
use crate::note_expr::NoteExprKind;
use crate::plugins::AllLabels;
use crate::projects::import_report::ImportReport;
use crate::session::{Clip, ExprKind, Insert, Kind, Session, Track};

/// A session mapped to DAWproject.
pub struct Exported {
    pub document: Document,
    pub report: ImportReport,
}

/// An element as it is written: attributes in order, then its text or
/// its children.
struct El {
    name: &'static str,
    attrs: Vec<(&'static str, String)>,
    text: String,
    children: Vec<El>,
}

impl El {
    fn new(name: &'static str) -> El {
        El {
            name,
            attrs: Vec::new(),
            text: String::new(),
            children: Vec::new(),
        }
    }

    fn text(mut self, text: &str) -> El {
        self.text = text.to_string();
        self
    }

    fn a(mut self, key: &'static str, value: impl ToString) -> El {
        self.attrs.push((key, value.to_string()));
        self
    }

    fn child(mut self, child: El) -> El {
        self.children.push(child);
        self
    }

    fn write(&self, out: &mut String, depth: usize) {
        let pad = "    ".repeat(depth);
        let _ = write!(out, "{pad}<{}", self.name);
        for (k, v) in &self.attrs {
            let _ = write!(out, " {k}=\"{}\"", quick_xml::escape::escape(v.as_str()));
        }
        if !self.text.is_empty() {
            let _ = writeln!(
                out,
                ">{}</{}>",
                quick_xml::escape::escape(self.text.as_str()),
                self.name
            );
            return;
        }
        if self.children.is_empty() {
            out.push_str("/>\n");
            return;
        }
        out.push_str(">\n");
        for c in &self.children {
            c.write(out, depth + 1);
        }
        let _ = writeln!(out, "{pad}</{}>", self.name);
    }
}

fn xml(root: &El) -> Vec<u8> {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
    root.write(&mut out, 0);
    out.into_bytes()
}

const MASTER: &str = "master";
/// The master channel's id: what every top-level track plays to.
const MASTER_CHANNEL: &str = "master-channel";

fn track_id(id: u32) -> String {
    format!("track-{id}")
}

fn channel_id(id: u32) -> String {
    format!("channel-{id}")
}

fn volume_id(id: u32) -> String {
    format!("volume-{id}")
}

fn pan_id(id: u32) -> String {
    format!("pan-{id}")
}

fn send_id(id: u32, ret: u32) -> String {
    format!("send-{id}-{ret}")
}

/// A fader level (dB, −70 silent) as DAWproject's linear gain.
fn linear(db: f32) -> f64 {
    if db <= -70.0 {
        0.0
    } else {
        10f64.powf(f64::from(db) / 20.0)
    }
}

struct Exporter<'a> {
    session: &'a Session,
    dir: &'a Path,
    catalog: &'a [PluginInfo],
    /// Loaded plugins' parameters, to name an automated one by its id.
    labels: &'a AllLabels,
    /// The plugin parameters written, by their DAWproject id.
    params: HashSet<String>,
    report: ImportReport,
    media: Vec<(String, Vec<u8>)>,
    /// Audio already embedded: (project file, archive path, channels, rate, seconds).
    audio: Vec<(String, String, usize, u32, f64)>,
    next_id: u32,
}

/// Map `session` (its project folder `dir`, whose audio it embeds) onto
/// a DAWproject document titled `title`. `catalog` tells plugins' formats
/// and kinds; `labels`, the loaded plugins' parameter ids, which name
/// their automation. Nothing in the session is left out without a report
/// line.
pub fn map(
    session: &Session,
    dir: &Path,
    title: &str,
    catalog: &[PluginInfo],
    labels: &AllLabels,
) -> Exported {
    let mut ex = Exporter {
        session,
        dir,
        catalog,
        labels,
        params: HashSet::new(),
        report: ImportReport::default(),
        media: Vec::new(),
        audio: Vec::new(),
        next_id: 0,
    };
    let project = ex.project();
    let metadata = El::new("MetaData").child(El::new("Title").text(title));
    let mut seen = std::collections::HashSet::new();
    ex.report.items.retain(|line| seen.insert(line.clone()));
    Exported {
        document: Document {
            project_xml: xml(&project),
            metadata_xml: Some(xml(&metadata)),
            media: ex.media,
        },
        report: ex.report,
    }
}

impl Exporter<'_> {
    fn id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}-{}", self.next_id)
    }

    fn tempo(&self) -> f64 {
        self.session.transport.tempo
    }

    fn project(&mut self) -> El {
        let s = self.session;
        let t = &s.transport;
        let transport = El::new("Transport")
            .child(
                El::new("Tempo")
                    .a("unit", "bpm")
                    .a("value", t.tempo)
                    .a("name", "Tempo")
                    .a("id", "tempo"),
            )
            .child(
                El::new("TimeSignature")
                    .a("numerator", t.num)
                    .a("denominator", t.den)
                    .a("id", "time-signature"),
            );
        self.session_notes();
        let mut structure = El::new("Structure").child(self.master());
        let tracks: Vec<&Track> = s.tracks.iter().collect();
        let mut k = 0;
        while k < tracks.len() {
            let (el, used) = self.track(&tracks, k);
            structure = structure.child(el);
            k += used;
        }
        let mut lanes = El::new("Lanes").a("timeUnit", "beats").a("id", "lanes");
        for t in &tracks {
            if let Some(lane) = self.lane(t) {
                lanes = lanes.child(lane);
            }
        }
        El::new("Project")
            .a("version", "1.0")
            .child(
                El::new("Application")
                    .a("name", "Bloom")
                    .a("version", env!("CARGO_PKG_VERSION")),
            )
            .child(transport)
            .child(structure)
            .child(El::new("Arrangement").a("id", "arrangement").child(lanes))
    }

    /// What the session holds beyond its tracks that DAWproject has no place for.
    fn session_notes(&mut self) {
        let s = self.session;
        if !s.main_strip.neutral() {
            self.report
                .add("Main’s channel strip (EQ, compressor, limiter) was not exported.");
        }
        if !s.knobs.is_empty() {
            self.report.add(format!(
                "{} controller knob mapping{} not exported.",
                s.knobs.len(),
                plural(s.knobs.len())
            ));
        }
        if !s.ara.is_empty() {
            self.report
                .add("ARA edits (Melodyne and the like) were not exported; print them to audio first to keep them.");
        }
    }

    fn master(&mut self) -> El {
        El::new("Track")
            .a("contentType", "")
            .a("name", "Main")
            .a("id", MASTER)
            .child(
                El::new("Channel")
                    .a("audioChannels", 2)
                    .a("role", "master")
                    .a("id", MASTER_CHANNEL)
                    .child(
                        El::new("Volume")
                            .a("unit", "linear")
                            .a("value", linear(self.session.main_db))
                            .a("min", 0)
                            .a("max", linear(6.0))
                            .a("name", "Volume")
                            .a("id", "master-volume"),
                    ),
            )
    }

    /// The track at `k` (a group with the run of tracks in it); returns
    /// it and how many tracks of the list it took.
    fn track(&mut self, tracks: &[&Track], k: usize) -> (El, usize) {
        let t = tracks[k];
        let content = match t.kind {
            Kind::Audio | Kind::Return => "audio",
            Kind::Midi => "notes",
            Kind::Group => "tracks",
        };
        let mut el = El::new("Track")
            .a("contentType", content)
            .a("loaded", true)
            .a("name", &t.name)
            .a("id", track_id(t.id));
        if let Some(c) = t
            .color
            .and_then(|c| crate::theme::PALETTE.get(usize::from(c)))
        {
            el = el.a("color", format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()));
        }
        let destination = match t.group {
            Some(g) => channel_id(g),
            None => MASTER_CHANNEL.to_string(),
        };
        el = el.child(self.channel(t, &destination));
        let mut used = 1;
        if t.kind == Kind::Group {
            while k + used < tracks.len() && tracks[k + used].group == Some(t.id) {
                let (child, n) = self.track(tracks, k + used);
                el = el.child(child);
                used += n;
            }
        }
        (el, used)
    }

    fn channel(&mut self, t: &Track, destination: &str) -> El {
        let who = format!("Track ‘{}’", t.name);
        let role = match t.kind {
            Kind::Return => "effect",
            Kind::Group => "submix",
            Kind::Audio | Kind::Midi => "regular",
        };
        self.track_notes(t, &who);
        let mut ch = El::new("Channel")
            .a("audioChannels", 2)
            .a("destination", destination)
            .a("role", role)
            .a("solo", t.solo)
            .a("id", channel_id(t.id));
        let devices: Vec<El> = t
            .inserts
            .iter()
            .enumerate()
            .filter_map(|(k, insert)| self.device(t, k, insert, &who))
            .collect();
        if !devices.is_empty() {
            let mut d = El::new("Devices");
            d.children = devices;
            ch = ch.child(d);
        }
        ch = ch
            .child(
                El::new("Mute")
                    .a("value", t.mute)
                    .a("name", "Mute")
                    .a("id", format!("mute-{}", t.id)),
            )
            .child(
                El::new("Pan")
                    .a("unit", "normalized")
                    .a("value", automation::pan_norm(t.pan))
                    .a("min", 0)
                    .a("max", 1)
                    .a("name", "Pan")
                    .a("id", pan_id(t.id)),
            );
        // Every return the track sends to, or automates a send to.
        let mut returns: BTreeSet<u32> = t.sends.keys().copied().collect();
        returns.extend(t.automation.iter().filter_map(|e| match e.param {
            Param::Send(r) => Some(r),
            _ => None,
        }));
        let returns: Vec<&Track> = returns
            .into_iter()
            .filter_map(|r| {
                let found = self
                    .session
                    .tracks
                    .iter()
                    .find(|x| x.id == r && x.is_return());
                if found.is_none() {
                    self.report.add(format!(
                        "{who}: a send to a track that is not a return was not exported."
                    ));
                }
                found
            })
            .collect();
        if !returns.is_empty() {
            let mut sends = El::new("Sends");
            for r in returns {
                let db = t.sends.get(&r.id).copied().unwrap_or(-70.0);
                sends = sends.child(
                    El::new("Send")
                        .a("destination", channel_id(r.id))
                        .a("type", if r.pre { "pre" } else { "post" })
                        .a("id", format!("send-slot-{}-{}", t.id, r.id))
                        .child(
                            El::new("Volume")
                                .a("unit", "linear")
                                .a("value", linear(db))
                                .a("min", 0)
                                .a("max", 1)
                                .a("name", format!("Send to {}", r.name))
                                .a("id", send_id(t.id, r.id)),
                        ),
                );
            }
            ch = ch.child(sends);
        }
        ch.child(
            El::new("Volume")
                .a("unit", "linear")
                .a("value", linear(t.volume_db))
                .a("min", 0)
                .a("max", linear(6.0))
                .a("name", "Volume")
                .a("id", volume_id(t.id)),
        )
    }

    /// A track's settings DAWproject has no place for.
    fn track_notes(&mut self, t: &Track, who: &str) {
        if !t.strip.neutral() {
            self.report.add(format!(
                "{who}: its channel strip (EQ and compressor) was not exported."
            ));
        }
        if t.output.is_some() {
            self.report.add(format!(
                "{who} plays to a hardware output; it was exported playing to Main."
            ));
        }
        if t.insert.is_some() {
            self.report
                .add(format!("{who}: its hardware insert was not exported."));
        }
        if t.plugin_input.is_some() {
            self.report.add(format!(
                "{who}: its input from another track’s plugin was not exported."
            ));
        }
        let scenes = t.fx_scenes.iter().filter(|s| s.is_some()).count();
        if scenes > 0 {
            self.report.add(format!(
                "{who}: {scenes} FX scene{} not exported; the plugins as they are now were.",
                plural(scenes)
            ));
        }
        if t.frozen.is_some() {
            self.report.add(format!(
                "{who} is frozen; its clips and plugins were exported, not the frozen audio."
            ));
        }
    }

    /// A plugin insert as a device, or a report line.
    fn device(&mut self, t: &Track, k: usize, insert: &Insert, who: &str) -> Option<El> {
        let info = self
            .catalog
            .iter()
            .find(|info| info.id.to_string() == insert.plugin);
        // An insert imported from DAWproject whose plugin was not installed keeps its id.
        let kept = insert
            .plugin
            .strip_prefix("dawproject:")
            .and_then(|rest| rest.split_once(':'));
        let id: Option<PluginId> = insert.plugin.parse().ok();
        let format = match (info, kept) {
            (Some(info), _) => Some(info.format),
            (None, Some(("vst3", _))) => Some(Format::Vst3),
            (None, Some(("clap", _))) => Some(Format::Clap),
            (None, Some(("au", _))) => Some(Format::AudioUnit),
            (None, _) => match &id {
                Some(PluginId::AudioUnit(_)) => Some(Format::AudioUnit),
                Some(PluginId::Vst3Class(..)) => Some(Format::Vst3),
                Some(PluginId::Bundle(p)) => match p.extension().and_then(|e| e.to_str()) {
                    Some(e) if e.eq_ignore_ascii_case("vst3") => Some(Format::Vst3),
                    Some(e) if e.eq_ignore_ascii_case("clap") => Some(Format::Clap),
                    _ => None,
                },
                None => None,
            },
        };
        let Some(format) = format else {
            self.report.add(format!(
                "{who}: plugin ‘{}’ was not exported (Bloom cannot tell its format).",
                insert.name
            ));
            return None;
        };
        let device_id = match (kept, format, &id) {
            (Some((_, kept)), _, _) => Some(kept.to_string()),
            (None, Format::Vst3, Some(id)) => {
                bitdepth_plugins::vst3_class(id).map(|c| c.to_string())
            }
            (None, Format::AudioUnit, Some(PluginId::AudioUnit([t, s, m]))) => {
                Some(format!("{t}/{s}/{m}"))
            }
            _ => None,
        };
        if device_id.is_none() {
            self.report.add(format!(
                "{who}: plugin ‘{}’ was exported by name only (Bloom does not know its {} id); the DAW opening it finds it by name.",
                insert.name,
                if format == Format::Clap { "CLAP" } else { "VST3 class" }
            ));
        }
        let instrument = match info.map(|i| i.kind) {
            Some(bitdepth_plugins::Kind::Instrument) => true,
            Some(bitdepth_plugins::Kind::Effect) => false,
            _ => t.kind == Kind::Midi && k == 0,
        };
        if insert.stereo_outputs > 1 {
            self.report.add(format!(
                "{who}: plugin ‘{}’’s extra outputs were not exported; it plays its main output.",
                insert.name
            ));
        }
        let (tag, ext) = match format {
            Format::Vst3 => ("Vst3Plugin", "vstpreset"),
            Format::Clap => ("ClapPlugin", "clap-preset"),
            Format::AudioUnit => ("AuPlugin", "aupreset"),
        };
        let mut el = El::new(tag);
        if let Some(d) = &device_id {
            el = el.a("deviceID", d);
        }
        el = el
            .a("deviceName", &insert.name)
            .a(
                "deviceRole",
                if instrument { "instrument" } else { "audioFX" },
            )
            .a("deviceVendor", &insert.vendor)
            .a("loaded", true)
            .a("name", &insert.name)
            .a("id", format!("device-{}", insert.uid));
        // Each parameter with a manual value or automation (automation
        // names it by the plugin's own id). Only a manual value is written
        // as one: an automated parameter's envelope sets it.
        let mut listed: BTreeMap<u32, Option<f64>> =
            insert.automation.keys().map(|&pid| (pid, None)).collect();
        for e in &t.automation {
            if let Param::Plugin { insert: uid, index } = e.param {
                if let (true, Some(pid)) = (uid == insert.uid, self.param_id(uid, index)) {
                    listed.insert(pid, None);
                }
            }
        }
        listed.extend(insert.values.iter().map(|(&pid, &v)| (pid, Some(v))));
        if !listed.is_empty() {
            let mut params = El::new("Parameters");
            for (&pid, &v) in &listed {
                self.params.insert(param_id(insert.uid, pid));
                let mut p = El::new("RealParameter")
                    .a("parameterID", pid)
                    .a("unit", "normalized");
                if let Some(v) = v {
                    p = p.a("value", v);
                }
                params = params.child(p.a("min", 0).a("max", 1).a("id", param_id(insert.uid, pid)));
            }
            el = el.child(params);
        }
        el = el.child(
            El::new("Enabled")
                .a("value", !insert.bypass)
                .a("name", "On/Off")
                .a("id", format!("enabled-{}", insert.uid)),
        );
        if !insert.state.is_empty() {
            let bytes = match format {
                Format::Vst3 => vstpreset(
                    device_id
                        .as_deref()
                        .filter(|d| d.len() == 32)
                        .unwrap_or("00000000000000000000000000000000"),
                    &insert.state,
                ),
                _ => insert.state.to_vec(),
            };
            let path = format!("plugins/{}.{ext}", insert.uid);
            self.media.push((path.clone(), bytes));
            el = el.child(El::new("State").a("path", path).a("external", false));
        }
        Some(el)
    }

    /// A track's clips and automation on its own lane.
    fn lane(&mut self, t: &Track) -> Option<El> {
        let who = format!("Track ‘{}’", t.name);
        let mut lane = El::new("Lanes")
            .a("track", track_id(t.id))
            .a("id", format!("lanes-{}", t.id));
        if !t.clips.is_empty() {
            let mut clips = El::new("Clips").a("id", format!("clips-{}", t.id));
            for c in t.clips.iter() {
                let el = if c.is_midi() {
                    Some(self.midi_clip(c, &who))
                } else {
                    self.audio_clip(c, &who)
                };
                if let Some(el) = el {
                    clips = clips.child(el);
                }
            }
            lane = lane.child(clips);
        }
        for e in &t.automation {
            if let Some(points) = self.envelope(t, e, &who) {
                lane = lane.child(points);
            }
        }
        for ins in &t.inserts {
            for points in self.waiting(ins) {
                lane = lane.child(points);
            }
        }
        (!lane.children.is_empty()).then_some(lane)
    }

    fn midi_clip(&mut self, c: &Clip, who: &str) -> El {
        let mut el = El::new("Clip")
            .a("time", c.start)
            .a("duration", c.length)
            .a("playStart", c.offset)
            .a("name", &c.name);
        if c.fade_in > 0.0 || c.fade_out > 0.0 {
            el = el
                .a("fadeTimeUnit", "beats")
                .a("fadeInTime", c.fade_in)
                .a("fadeOutTime", c.fade_out);
        }
        let mut notes = El::new("Notes").a("id", self.id("notes"));
        let mut tuned = 0;
        for n in c.notes.iter() {
            tuned += usize::from(n.tuning != 0.0);
            let mut note = El::new("Note")
                .a("time", n.beat)
                .a("duration", n.len)
                .a("channel", 0)
                .a("key", n.key)
                .a("vel", n.velocity);
            for curve in &n.expression {
                let expression = match curve.kind {
                    NoteExprKind::Pitch => "transpose",
                    NoteExprKind::Timbre => "timbre",
                    NoteExprKind::Pressure => "pressure",
                };
                let mut points = El::new("Points")
                    .a("id", self.id("note-points"))
                    .child(El::new("Target").a("expression", expression));
                for [beat, value] in &curve.points {
                    points = points.child(
                        El::new("RealPoint")
                            .a("time", beat)
                            .a("value", value)
                            .a("interpolation", "linear"),
                    );
                }
                note = note.child(points);
            }
            notes = notes.child(note);
        }
        if tuned > 0 {
            self.report.add(format!(
                "{who}: clip ‘{}’: the tuning of {tuned} note{} was not exported (DAWproject notes sit on their key).",
                c.name,
                plural(tuned)
            ));
        }
        el = el.child(notes);
        // Bloom holds each controller value until the next: hold points.
        let mut kinds: Vec<ExprKind> = Vec::new();
        for x in &c.expression {
            if !kinds.contains(&x.kind) {
                kinds.push(x.kind);
            }
        }
        for kind in kinds {
            let target = match kind {
                ExprKind::Cc(n) => El::new("Target")
                    .a("expression", "channelController")
                    .a("channel", 0)
                    .a("controller", n),
                ExprKind::PitchBend => El::new("Target")
                    .a("expression", "pitchBend")
                    .a("channel", 0),
                ExprKind::Pressure => El::new("Target")
                    .a("expression", "channelPressure")
                    .a("channel", 0),
            };
            let mut points = El::new("Points")
                .a("unit", "normalized")
                .a("id", self.id("clip-points"))
                .child(target);
            for x in c.expression.iter().filter(|x| x.kind == kind) {
                let value = match kind {
                    ExprKind::PitchBend => (f64::from(x.value) + 1.0) / 2.0,
                    _ => f64::from(x.value),
                };
                points = points.child(
                    El::new("RealPoint")
                        .a("time", x.beat)
                        .a("value", value)
                        .a("interpolation", "hold"),
                );
            }
            el = el.child(points);
        }
        el
    }

    fn audio_clip(&mut self, c: &Clip, who: &str) -> Option<El> {
        let Some((path, channels, rate, seconds)) = self.embed(&c.file, who) else {
            self.report.add(format!(
                "{who}: clip ‘{}’ was not exported: its audio file ‘{}’ could not be read.",
                c.name, c.file
            ));
            return None;
        };
        if c.transpose != 0 || c.detune != 0 {
            self.report.add(format!(
                "{who}: clip ‘{}’’s transpose/detune was not exported; it plays at the file’s pitch.",
                c.name
            ));
        }
        if c.gain_db != 0.0 {
            self.report.add(format!(
                "{who}: clip ‘{}’’s gain ({:+.1} dB) was not exported; it plays at the file’s level.",
                c.name, c.gain_db
            ));
        }
        let mut el = El::new("Clip")
            .a("time", c.start)
            .a("duration", c.span(self.tempo()))
            .a("contentTimeUnit", "seconds")
            .a("playStart", c.offset)
            .a("name", &c.name);
        if c.fade_in > 0.0 || c.fade_out > 0.0 {
            el = el
                .a("fadeTimeUnit", "seconds")
                .a("fadeInTime", c.fade_in)
                .a("fadeOutTime", c.fade_out);
        }
        Some(
            el.child(
                El::new("Audio")
                    .a("channels", channels)
                    .a("sampleRate", rate)
                    .a("duration", seconds)
                    .a("timeUnit", "seconds")
                    .a("id", self.id("audio"))
                    .child(El::new("File").a("path", path).a("external", false)),
            ),
        )
    }

    /// The archive path an audio file is embedded at, with its channels,
    /// rate and length in seconds; each file is embedded once.
    fn embed(&mut self, file: &str, who: &str) -> Option<(String, usize, u32, f64)> {
        if let Some((_, path, ch, rate, secs)) = self.audio.iter().find(|a| a.0 == file) {
            return Some((path.clone(), *ch, *rate, *secs));
        }
        let source = self.dir.join(file);
        let (channels, rate, seconds) = match audio_info(&source) {
            Ok(info) => info,
            Err(e) => {
                self.report.add(format!(
                    "{who}: audio file ‘{file}’ could not be read ({e})."
                ));
                return None;
            }
        };
        let bytes = std::fs::read(&source).ok()?;
        let name = Path::new(file)
            .file_name()
            .map_or_else(|| "audio.wav".into(), |n| n.to_string_lossy().into_owned());
        let path = (1..)
            .map(|n| {
                if n == 1 {
                    format!("audio/{name}")
                } else {
                    format!("audio/{n} {name}")
                }
            })
            .find(|p| !self.media.iter().any(|(m, _)| m == p))
            .expect("some name is free");
        self.media.push((path.clone(), bytes));
        self.audio
            .push((file.to_string(), path.clone(), channels, rate, seconds));
        Some((path, channels, rate, seconds))
    }

    /// An envelope as `Points` on the parameter it moves, or a report line.
    fn envelope(&mut self, t: &Track, e: &automation::Envelope, who: &str) -> Option<El> {
        if e.points.is_empty() {
            return None;
        }
        let (target, unit, value): (String, &str, Box<dyn Fn(f32) -> f64>) = match e.param {
            Param::Volume => (
                volume_id(t.id),
                "linear",
                Box::new(|n| linear(automation::volume_db(n))),
            ),
            Param::Pan => (pan_id(t.id), "normalized", Box::new(f64::from)),
            Param::Send(r) => {
                if !self
                    .session
                    .tracks
                    .iter()
                    .any(|x| x.id == r && x.is_return())
                {
                    return None;
                }
                (
                    send_id(t.id, r),
                    "linear",
                    Box::new(|n| linear(automation::send_db(n))),
                )
            }
            Param::Plugin { insert, index } => {
                let target = self
                    .param_id(insert, index)
                    .map(|pid| param_id(insert, pid))
                    .filter(|id| self.params.contains(id));
                let Some(target) = target else {
                    let name = t
                        .inserts
                        .iter()
                        .find(|i| i.uid == insert)
                        .map_or("a removed plugin", |i| i.name.as_str());
                    self.report.add(format!(
                        "{who}: automation of plugin ‘{name}’ parameter {index} was not exported (the plugin is not loaded, so Bloom cannot name the parameter by its id)."
                    ));
                    return None;
                };
                (target, "normalized", Box::new(f64::from))
            }
        };
        let what = match e.param {
            Param::Send(r) => format!(
                "send to ‘{}’",
                self.session
                    .tracks
                    .iter()
                    .find(|x| x.id == r)
                    .map_or("", |x| x.name.as_str())
            ),
            Param::Plugin { insert, index } => {
                let name = t
                    .inserts
                    .iter()
                    .find(|i| i.uid == insert)
                    .map_or("", |i| i.name.as_str());
                let param = self
                    .labels
                    .get(&insert)
                    .and_then(|l| l.params.get(index as usize))
                    .map_or_else(|| format!("parameter {}", index + 1), |p| format!("‘{p}’"));
                format!("plugin ‘{name}’ {param}")
            }
            other => other.label(&[]).to_lowercase(),
        };
        if e.points.iter().any(|p| p.curve != 0.0) {
            self.report.add(format!(
                "{who}: the curved segments of its {what} automation were exported straight."
            ));
        }
        if !e.enabled {
            self.report.add(format!(
                "{who}: its {what} automation was switched off by a manual change; it was exported switched on."
            ));
        }
        Some(self.points(target, unit, &e.points, &*value))
    }

    /// Automation still waiting on insert `ins` for its plugin (see
    /// `Insert::automation`): already named by the plugin's own ids.
    fn waiting(&mut self, ins: &Insert) -> Vec<El> {
        let mut out = Vec::new();
        for (&pid, bps) in &ins.automation {
            let id = param_id(ins.uid, pid);
            if self.params.contains(&id) {
                out.push(self.points(id, "normalized", bps, &f64::from));
            }
        }
        out
    }

    fn points(&mut self, target: String, unit: &str, bps: &[Bp], value: &dyn Fn(f32) -> f64) -> El {
        let mut points = El::new("Points")
            .a("unit", unit)
            .a("id", self.id("points"))
            .child(El::new("Target").a("parameter", target));
        for p in bps {
            points = points.child(
                El::new("RealPoint")
                    .a("time", p.beat)
                    .a("value", value(p.value))
                    .a("interpolation", "linear"),
            );
        }
        points
    }

    /// Parameter `index` of loaded insert `uid`: the plugin's own id.
    fn param_id(&self, uid: u32, index: u32) -> Option<u32> {
        self.labels
            .get(&uid)?
            .param_ids
            .get(index as usize)
            .copied()
    }
}

/// A plugin parameter's DAWproject id: insert `uid`, the plugin's own `pid`.
fn param_id(uid: u32, pid: u32) -> String {
    format!("param-{uid}-{pid}")
}

/// An audio file's channels, rate and length in seconds: from a WAV's
/// header (what a project's own files are), else by decoding it.
fn audio_info(path: &Path) -> Result<(usize, u32, f64), String> {
    let wav = std::fs::File::open(path)
        .map_err(|e| e.to_string())
        .and_then(|f| {
            stave_wav::Header::read(&mut std::io::BufReader::new(f)).map_err(|e| e.to_string())
        });
    let (channels, rate, frames) = match wav {
        Ok(h) => (
            usize::from(h.format.channels),
            h.format.rate,
            h.frames as f64,
        ),
        Err(_) => {
            let d = crate::projects::decode::decode(path)?;
            let frames = d.channels.first().map_or(0, Vec::len);
            (d.channels.len(), d.rate, frames as f64)
        }
    };
    if channels == 0 || rate == 0 {
        return Err("it holds no audio".into());
    }
    Ok((channels, rate, frames / f64::from(rate)))
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// A `.vstpreset` holding `component` (the `Comp` chunk) for `class` (32
/// hex digits): the layout Steinberg's SDK writes and the importer reads.
fn vstpreset(class: &str, component: &[u8]) -> Vec<u8> {
    let mut b = b"VST3".to_vec();
    b.extend(1i32.to_le_bytes());
    b.extend(class.as_bytes());
    let list = 48 + component.len();
    b.extend((list as i64).to_le_bytes());
    b.extend(component);
    b.extend(b"List");
    b.extend(1i32.to_le_bytes());
    b.extend(b"Comp");
    b.extend(48i64.to_le_bytes());
    b.extend((component.len() as i64).to_le_bytes());
    b
}

/// Export the project in `dir` (its `session`) to `file`; the report of
/// what did not map. The archive appears whole or not at all.
pub fn write_file(
    session: &Session,
    dir: &Path,
    file: &Path,
    catalog: &[PluginInfo],
    labels: &AllLabels,
) -> Result<ImportReport, String> {
    let title = crate::projects::name(dir);
    let exported = map(session, dir, &title, catalog, labels);
    if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not make {}: {e}", parent.display()))?;
    }
    let partial = file.with_extension("dawproject.partial");
    let result = super::write(&partial, &exported.document).and_then(|()| {
        std::fs::rename(&partial, file)
            .map_err(|e| format!("could not finish {}: {e}", file.display()))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result.map(|()| exported.report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::{Bp, Envelope};
    use crate::note_expr::NoteCurve;
    use crate::session::{Expr, Note};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    const CLASS: &str = "0123456789ABCDEF0123456789ABCDEF";
    const RATE: u32 = 48_000;

    fn catalog() -> Vec<PluginInfo> {
        vec![PluginInfo {
            id: PluginId::Vst3Class("/VST3/Keys.vst3".into(), CLASS.parse().unwrap()),
            name: "Keys Pro".into(),
            vendor: "Example".into(),
            format: Format::Vst3,
            kind: bitdepth_plugins::Kind::Instrument,
        }]
    }

    /// Two seconds of a stereo tone, as the project's own file.
    fn write_tone(dir: &Path) -> String {
        let file = format!("{}/tone.wav", crate::projects::import::FOLDER);
        let path = dir.join(&file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let left: Vec<f32> = (0..2 * RATE)
            .map(|i| (i as f32 * 0.03).sin() * 0.5)
            .collect();
        let right: Vec<f32> = left.iter().map(|s| -s).collect();
        let mut out = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        stave_wav::write(&mut out, RATE, stave_wav::Sample::F32, &[&left, &right]).unwrap();
        file
    }

    fn envelope(param: Param, points: &[(f64, f32)]) -> Envelope {
        let mut e = Envelope::new(param);
        e.points = points
            .iter()
            .map(|&(beat, value)| Bp {
                beat,
                value,
                curve: 0.0,
            })
            .collect();
        e
    }

    /// A project using everything the mapping carries: a group holding an
    /// audio and a MIDI track, a pre-fader return, the main fader, tempo
    /// and meter, an audio clip with offset and fades, notes with their
    /// own curves, clip controller moves, automation with a step, and
    /// plugins with state and values (one installed, one not).
    fn session(dir: &Path) -> Session {
        let file = write_tone(dir);
        let mut band = Track::new(1, Kind::Group, "Band & Co".into());
        band.color = Some(3);
        band.volume_db = -3.0;
        let mut tone = Track::new(2, Kind::Audio, "Tone".into());
        tone.group = Some(1);
        tone.pan = -0.5;
        tone.mute = true;
        tone.sends.insert(4, -6.0);
        tone.automation = vec![
            envelope(
                Param::Volume,
                &[(0.0, 0.5), (4.0, 0.5), (4.0, 0.8), (8.0, 0.25)],
            ),
            envelope(Param::Send(4), &[(0.0, 0.2), (2.0, 0.9)]),
        ];
        tone.lanes = vec![Param::Volume, Param::Send(4)];
        tone.clips = vec![Clip {
            id: 1,
            name: "Take 1".into(),
            file: file.clone(),
            start: 2.0,
            offset: 0.25,
            length: 1.0,
            fade_in: 0.1,
            fade_out: 0.2,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
            gain_db: 0.0,
        }]
        .into();
        let mut keys = Track::new(3, Kind::Midi, "Keys".into());
        keys.group = Some(1);
        keys.solo = true;
        keys.volume_db = 2.5;
        keys.automation = vec![envelope(Param::Pan, &[(0.0, 0.0), (16.0, 1.0)])];
        keys.lanes = vec![Param::Pan];
        keys.inserts = vec![
            Insert {
                uid: 10,
                plugin: format!("/VST3/Keys.vst3#{CLASS}"),
                stereo_outputs: 1,
                name: "Keys Pro".into(),
                vendor: "Example".into(),
                bypass: true,
                state: b"component state".to_vec().into(),
                values: BTreeMap::from([(7, 0.25), (1001, 0.75)]),
                automation: Default::default(),
                mpe_bend: crate::session::MPE_BEND,
            },
            Insert {
                uid: 11,
                plugin: "dawproject:clap:com.example.lost".into(),
                stereo_outputs: 1,
                name: "Lost Synth".into(),
                vendor: String::new(),
                bypass: false,
                state: b"clap state".to_vec().into(),
                values: BTreeMap::new(),
                automation: Default::default(),
                mpe_bend: crate::session::MPE_BEND,
            },
        ];
        let mut bent = Note::new(1.0, 0.5, 64, 0.5);
        bent.expression = vec![
            NoteCurve {
                kind: NoteExprKind::Pitch,
                points: vec![[0.0, 0.0], [0.5, 2.0]],
            },
            NoteCurve {
                kind: NoteExprKind::Pressure,
                points: vec![[0.25, 0.75]],
            },
        ];
        keys.clips = vec![Clip {
            id: 2,
            name: "Chords".into(),
            file: String::new(),
            start: 4.0,
            offset: 1.0,
            length: 6.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: vec![
                Note::new(0.0, 1.0, 60, 0.8),
                bent,
                Note::new(3.0, 2.0, 67, 1.0),
            ]
            .into(),
            expression: vec![
                Expr {
                    beat: 0.0,
                    kind: ExprKind::SUSTAIN,
                    value: 1.0,
                },
                Expr {
                    beat: 0.5,
                    kind: ExprKind::PitchBend,
                    value: -0.25,
                },
                Expr {
                    beat: 2.0,
                    kind: ExprKind::SUSTAIN,
                    value: 0.0,
                },
                Expr {
                    beat: 2.5,
                    kind: ExprKind::Pressure,
                    value: 0.6,
                },
            ],
            transpose: 0,
            detune: 0,
            gain_db: 0.0,
        }]
        .into();
        let mut verb = Track::new(4, Kind::Return, "Verb".into());
        verb.pre = true;
        verb.volume_db = -70.0;
        let mut s = Session {
            next: 20,
            next_clip: 3,
            main_db: -2.0,
            tracks: vec![band, tone, keys, verb].into(),
            ..Session::default()
        };
        s.transport.tempo = 100.0;
        (s.transport.num, s.transport.den) = (3, 4);
        s
    }

    /// What the mapping carries, with ids replaced by track positions so two
    /// sessions built apart compare.
    fn mapped(s: &Session, dir: &Path) -> Vec<String> {
        let pos = |id: u32| s.tracks.iter().position(|t| t.id == id);
        let r = |v: f64| format!("{:.4}", v);
        let mut out = vec![format!(
            "transport {} {}/{} main {}",
            s.transport.tempo,
            s.transport.num,
            s.transport.den,
            r(f64::from(s.main_db))
        )];
        for t in s.tracks.iter() {
            let sends: Vec<String> = t
                .sends
                .iter()
                .map(|(k, v)| format!("{:?}:{}", pos(*k), r(f64::from(*v))))
                .collect();
            out.push(format!(
                "track {:?} {} colour {:?} vol {} pan {} mute {} solo {} group {:?} sends {sends:?} pre {}",
                t.kind,
                t.name,
                t.color,
                r(f64::from(t.volume_db)),
                r(f64::from(t.pan)),
                t.mute,
                t.solo,
                t.group.map(pos),
                t.pre
            ));
            for i in &t.inserts {
                out.push(format!(
                    "  insert {} {} {} bypass {} state {:?} values {:?}",
                    i.plugin,
                    i.name,
                    i.vendor,
                    i.bypass,
                    String::from_utf8_lossy(&i.state),
                    i.values
                ));
            }
            let mut envelopes: Vec<String> = t
                .automation
                .iter()
                .filter(|e| !e.points.is_empty())
                .map(|e| {
                    let param = match e.param {
                        Param::Send(k) => format!("send {:?}", pos(k)),
                        other => format!("{other:?}"),
                    };
                    let points: Vec<String> = e
                        .points
                        .iter()
                        .map(|p| format!("{}:{}", r(p.beat), r(f64::from(p.value))))
                        .collect();
                    format!("  envelope {param} {points:?}")
                })
                .collect();
            envelopes.sort();
            out.extend(envelopes);
            for c in t.clips.iter() {
                let audio = if c.is_midi() {
                    String::new()
                } else {
                    let d = crate::projects::decode::decode(&dir.join(&c.file)).unwrap();
                    // A checksum that tells the channels and the samples' order apart.
                    let sum: f64 = d
                        .channels
                        .iter()
                        .enumerate()
                        .flat_map(|(ch, s)| {
                            s.iter().enumerate().map(move |(i, &v)| {
                                f64::from(v) * ((i % 97) as f64 + 100.0 * ch as f64 + 1.0)
                            })
                        })
                        .sum();
                    format!(
                        " audio {} ch {} frames at {} Hz, checksum {}",
                        d.channels.len(),
                        d.channels[0].len(),
                        d.rate,
                        r(sum)
                    )
                };
                out.push(format!(
                    "  clip {} at {} offset {} length {} fades {} {}{audio}",
                    c.name,
                    r(c.start),
                    r(c.offset),
                    r(c.length),
                    r(c.fade_in),
                    r(c.fade_out)
                ));
                for n in c.notes.iter() {
                    out.push(format!(
                        "    note {} {} {} {} {:?}",
                        r(n.beat),
                        r(n.len),
                        n.key,
                        n.velocity,
                        n.expression
                    ));
                }
                let mut expression: Vec<String> = c
                    .expression
                    .iter()
                    .map(|x| {
                        format!(
                            "    expr {} {:?} {}",
                            r(x.beat),
                            x.kind,
                            r(f64::from(x.value))
                        )
                    })
                    .collect();
                expression.sort();
                out.extend(expression);
            }
        }
        out
    }

    fn round_trip(
        name: &str,
    ) -> (
        Session,
        PathBuf,
        Session,
        PathBuf,
        ImportReport,
        ImportReport,
    ) {
        let root = crate::projects::scratch(name);
        let dir = root.join("Song");
        std::fs::create_dir_all(&dir).unwrap();
        let before = session(&dir);
        let file = root.join("Exports").join("Song.dawproject");
        let exported = write_file(&before, &dir, &file, &catalog(), &AllLabels::new()).unwrap();
        let (back, imported) =
            super::super::import::write_project(&file, &root.join("Projects"), &catalog(), RATE)
                .unwrap();
        let after = crate::projects::read(&back).unwrap();
        (before, dir, after, back, exported, imported.report)
    }

    /// Bloom → DAWproject → Bloom gives back everything the mapping carries.
    #[test]
    fn a_project_exported_and_imported_again_comes_back_the_same() {
        let (before, dir, after, back, exported, imported) = round_trip("dawproject-round-trip");
        assert!(exported.items.is_empty(), "{exported:?}");
        assert_eq!(
            imported.items,
            ["Track ‘Keys’: CLAP plugin ‘Lost Synth’ (com.example.lost) is not installed here; its insert and state are kept and load once it is."],
        );
        let (a, b) = (mapped(&before, &dir), mapped(&after, &back));
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x, y);
        }
        assert_eq!(a.len(), b.len(), "{a:#?}\n{b:#?}");
        assert!(back.ends_with("Song (from Bloom)"), "{}", back.display());
    }

    /// The archive is one the reference library reads: its entry names,
    /// structure, and every id a reference points at exists once.
    #[test]
    fn the_archive_is_a_well_formed_dawproject() {
        let root = crate::projects::scratch("dawproject-export-shape");
        let dir = root.join("Night & Day");
        std::fs::create_dir_all(&dir).unwrap();
        let file = root.join("Night.dawproject");
        write_file(&session(&dir), &dir, &file, &catalog(), &AllLabels::new()).unwrap();
        let doc = super::super::read(&file).unwrap();
        let mut names: Vec<&str> = doc.media.iter().map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "audio/tone.wav",
                "plugins/10.vstpreset",
                "plugins/11.clap-preset"
            ]
        );
        let root_el = super::super::xml::parse(&doc.project_xml, "Project.xml").unwrap();
        let mut ids = Vec::new();
        let mut refs = Vec::new();
        root_el.walk(&mut |el| {
            ids.extend(el.attr("id").map(str::to_string));
            for key in ["destination", "track", "parameter", "reference"] {
                refs.extend(el.attr(key).map(str::to_string));
            }
        });
        let unique: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "ids repeat: {ids:?}");
        for r in &refs {
            assert!(unique.contains(r), "{r} names nothing");
        }
        let meta =
            super::super::xml::parse(doc.metadata_xml.as_ref().unwrap(), "MetaData.xml").unwrap();
        assert_eq!(meta.child("Title").unwrap().text, "Night & Day");
        let preset = &doc
            .media
            .iter()
            .find(|(n, _)| n.ends_with(".vstpreset"))
            .unwrap()
            .1;
        assert!(preset.starts_with(format!("VST3\u{1}\0\0\0{CLASS}").as_bytes()));
        // A file left half-written never takes the name.
        assert!(!root.join("Night.dawproject.partial").exists());
    }

    /// A loaded plugin's automation goes out by the plugin's own parameter
    /// id, as does automation still waiting for its plugin; it comes back
    /// waiting on the insert by that id.
    #[test]
    fn plugin_automation_goes_by_the_plugins_parameter_id_and_comes_back() {
        let root = crate::projects::scratch("dawproject-plugin-automation");
        let dir = root.join("Song");
        std::fs::create_dir_all(&dir).unwrap();
        let mut before = session(&dir);
        let keys = before.tracks.iter_mut().find(|t| t.name == "Keys").unwrap();
        keys.automation.push(envelope(
            Param::Plugin {
                insert: 10,
                index: 1,
            },
            &[(0.0, 0.2), (8.0, 0.6)],
        ));
        keys.inserts[0].automation = BTreeMap::from([(
            42,
            vec![Bp {
                beat: 2.0,
                value: 0.9,
                curve: 0.0,
            }],
        )]);
        let labels = AllLabels::from([(
            10,
            std::sync::Arc::new(crate::plugins::Labels {
                params: vec!["Cutoff".into(), "Drive".into()],
                param_ids: vec![7, 1001],
                ..Default::default()
            }),
        )]);
        let file = root.join("Exports").join("Song.dawproject");
        let exported = write_file(&before, &dir, &file, &catalog(), &labels).unwrap();
        assert!(exported.items.is_empty(), "{exported:?}");
        let (back, _) =
            super::super::import::write_project(&file, &root.join("Projects"), &catalog(), RATE)
                .unwrap();
        let after = crate::projects::read(&back).unwrap();
        let keys = after.tracks.iter().find(|t| t.name == "Keys").unwrap();
        let bp = |beat, value| Bp {
            beat,
            value,
            curve: 0.0,
        };
        assert_eq!(
            keys.inserts[0].automation,
            BTreeMap::from([
                (42, vec![bp(2.0, 0.9)]),
                (1001, vec![bp(0.0, 0.2), bp(8.0, 0.6)]),
            ])
        );
        assert_eq!(
            keys.inserts[0].values,
            BTreeMap::from([(7, 0.25), (1001, 0.75)]),
            "manual values stay; an automated one gains none"
        );
    }

    /// What DAWproject cannot carry is listed, never dropped silently.
    #[test]
    fn what_does_not_map_is_reported() {
        let root = crate::projects::scratch("dawproject-export-report");
        let dir = root.join("Song");
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = session(&dir);
        let tracks = &mut s.tracks;
        let tone = &mut tracks[1];
        tone.automation[0].points[1].curve = 0.5;
        tone.automation.push(envelope(
            Param::Plugin {
                insert: 10,
                index: 3,
            },
            &[(0.0, 0.5)],
        ));
        let mut clip = tone.clips[0].clone();
        clip.transpose = 3;
        clip.gain_db = -4.5;
        clip.start = 10.0;
        clip.id = 9;
        let mut missing = clip.clone();
        missing.file = "Samples/Imported/gone.wav".into();
        missing.start = 20.0;
        tone.clips = vec![tone.clips[0].clone(), clip, missing].into();
        let keys = &mut tracks[2];
        let mut clips = keys.clips.to_vec();
        let mut notes = clips[0].notes.to_vec();
        notes[0].tuning = 0.5;
        clips[0].notes = notes.into();
        keys.clips = clips.into();
        keys.inserts[0].plugin = "/VST3/Other.vst3".into();
        keys.output = Some("Out 3".into());
        let text = map(&s, &dir, "Song", &[], &AllLabels::new()).report.text();
        for line in [
            "Track ‘Tone’: the curved segments of its volume automation were exported straight.",
            "Track ‘Tone’: automation of plugin ‘a removed plugin’ parameter 3 was not exported",
            "Track ‘Tone’: clip ‘Take 1’’s transpose/detune was not exported",
            "Track ‘Tone’: clip ‘Take 1’’s gain (-4.5 dB) was not exported",
            "Track ‘Tone’: clip ‘Take 1’ was not exported: its audio file ‘Samples/Imported/gone.wav’ could not be read.",
            "Track ‘Keys’: clip ‘Chords’: the tuning of 1 note was not exported",
            "Track ‘Keys’: plugin ‘Keys Pro’ was exported by name only",
            "Track ‘Keys’ plays to a hardware output",
        ] {
            assert!(text.contains(line), "missing {line:?} in\n{text}");
        }
    }
}
