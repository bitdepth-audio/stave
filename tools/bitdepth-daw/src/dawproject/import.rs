//! DAWproject → Bloom: a `.dawproject` mapped onto a new session, with an
//! [`ImportReport`] of everything that did not map exactly. Nothing is
//! dropped without a line in the report.
//!
//! - Structure: a `Track` holding tracks is a group, an `effect` channel
//!   a return, `notes` content a MIDI track, `audio` an audio track. The
//!   `master` channel sets Bloom's main fader. Returns go after the other
//!   tracks (Bloom keeps them out of groups).
//! - Time: Bloom has one tempo and one meter, so the first of each is
//!   used and later changes are reported. Everything is laid out in beats
//!   at that tempo; audio clips then keep seconds, so they stay where
//!   they sound.
//! - Clips: nested and looped clips are flattened into plain clips (a
//!   loop becomes one clip per pass). Identity warps map; any other
//!   stretch plays at the file's own speed and is reported.
//! - Automation of volume, pan and sends becomes envelopes; hold points
//!   become steps. Controller and pitch-bend points in a clip become the
//!   MIDI clip's expression.
//! - Plugins resolve against the scanned catalog (VST3 class id, else
//!   name). An unresolved plugin keeps its insert and state and loads as
//!   not installed; built-in DAWproject devices and VST2 are reported.
//!
//! [`map`] is portable and pure; [`write_project`] imports the audio and
//! writes the project folder. Both run off the audio thread.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use bitdepth_plugins::{Format, PluginInfo};

use super::xml::{self, Element};
use super::Document;
use crate::automation::{self, Bp, Param, MAX_POINTS};
use crate::note_expr::{NoteCurve, NoteExprKind};
use crate::projects::import_report::ImportReport;
use crate::session::{Clip, Expr, ExprKind, Insert, Kind, Note, Session, Track, Transport};

/// A project mapped from DAWproject. Audio clips name their source as
/// `#<index>` into `sources` until [`write_project`] imports it.
pub struct Mapped {
    pub session: Session,
    pub report: ImportReport,
    /// The application that wrote it (`Application name`).
    pub application: String,
    /// The project's title from `MetaData.xml`, if it has one.
    pub title: Option<String>,
    sources: Vec<Source>,
}

/// Where an audio clip's file is: inside the archive, or beside it.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    Embedded(String),
    External(String),
}

/// The most passes a looped clip unrolls into.
const MAX_PASSES: usize = 1024;
/// Linear controller moves become steps this far apart (beats).
const STEP: f64 = 1.0 / 32.0;
const EPS: f64 = 1e-9;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit {
    Beats,
    Seconds,
}

impl Unit {
    fn of(el: &Element, attr: &str, inherited: Unit) -> Unit {
        match el.attr(attr) {
            Some("seconds") => Unit::Seconds,
            Some("beats") => Unit::Beats,
            _ => inherited,
        }
    }
}

/// Where a clip's content plays in the song: content beat `at` sounds at
/// song beat `song`, and only song beats `from..to` are heard.
#[derive(Clone, Copy, Debug)]
struct Window {
    song: f64,
    at: f64,
    from: f64,
    to: f64,
}

impl Window {
    const SONG: Window = Window {
        song: 0.0,
        at: 0.0,
        from: f64::NEG_INFINITY,
        to: f64::INFINITY,
    };

    fn song(&self, content: f64) -> f64 {
        self.song + content - self.at
    }

    /// The content beat heard at the window's first song beat.
    fn first(&self) -> f64 {
        self.at + self.from - self.song
    }
}

/// A lane's point value as Bloom's 0…1 for its parameter.
type Norm = Box<dyn Fn(f64) -> Option<f32>>;

/// What an automation lane's `Target parameter` moves.
#[derive(Clone, Debug)]
enum Target {
    Volume(usize),
    Pan(usize),
    Send(usize, String),
    Mute(usize),
    Main(&'static str),
    Tempo,
    /// A device's parameter: `param` is its insert's uid and the plugin's
    /// own parameter id, when the file names one.
    Device {
        track: usize,
        what: String,
        param: Option<(u32, u32)>,
    },
}

/// A track as it is built: the Bloom track and what is resolved later.
struct Pending {
    track: Track,
    /// The kind the structure gave, if it was clear (else decided by the clips).
    sure: bool,
    destination: Option<String>,
    /// The group's channel id, for a track in a group.
    parent_channel: Option<String>,
    sends: Vec<RawSend>,
    audio: Vec<Clip>,
    midi: Vec<Clip>,
}

struct RawSend {
    to: String,
    db: f32,
    pre: bool,
}

struct Importer<'a> {
    document: &'a Document,
    base: Option<&'a Path>,
    catalog: &'a [PluginInfo],
    ids: HashMap<&'a str, &'a Element>,
    report: ImportReport,
    transport: Transport,
    tracks: Vec<Pending>,
    by_xml: HashMap<String, usize>,
    targets: HashMap<String, Target>,
    main_channel: Option<String>,
    /// The master's track and channel ids: lanes on it are the main's.
    main_ids: Vec<String>,
    main_db: f32,
    sources: Vec<Source>,
    next: u32,
    next_clip: u32,
}

/// Map a DAWproject onto a new session. `base` is the folder the file is
/// in (where `external` files and states are found). An error is a file
/// that is not a DAWproject at all; anything inside one that does not map
/// is a report line.
pub fn map(
    document: &Document,
    base: Option<&Path>,
    catalog: &[PluginInfo],
) -> Result<Mapped, String> {
    let root = xml::parse(&document.project_xml, "Project.xml")?;
    if root.name != "Project" {
        return Err("Project.xml: root element must be Project".into());
    }
    let mut ids = HashMap::new();
    root.walk(&mut |el| {
        if let Some(id) = el.attr("id") {
            ids.insert(id, el);
        }
    });
    let mut im = Importer {
        document,
        base,
        catalog,
        ids,
        report: ImportReport::default(),
        transport: Transport::default(),
        tracks: Vec::new(),
        by_xml: HashMap::new(),
        targets: HashMap::new(),
        main_channel: None,
        main_ids: Vec::new(),
        main_db: 0.0,
        sources: Vec::new(),
        next: 1,
        next_clip: 1,
    };
    im.project(&root);
    let (session, report, sources) = im.finish()?;
    let application = root
        .child("Application")
        .and_then(|a| a.attr("name"))
        .unwrap_or_default()
        .to_string();
    let title = document
        .metadata_xml
        .as_deref()
        .and_then(|m| xml::parse(m, "MetaData.xml").ok())
        .and_then(|m| m.child("Title").map(|t| t.text.trim().to_string()))
        .filter(|t| !t.is_empty());
    Ok(Mapped {
        session,
        report,
        application,
        title,
        sources,
    })
}

impl<'a> Importer<'a> {
    fn project(&mut self, root: &'a Element) {
        match root.attr("version") {
            Some(v) if v.split('.').next() == Some("1") => {}
            v => self.report.add(format!(
                "The file is DAWproject version {}; Bloom reads version 1 and read it as that.",
                v.unwrap_or("(none)")
            )),
        }
        self.transport(root);
        if let Some(structure) = root.child("Structure") {
            for el in &structure.children {
                match el.name.as_str() {
                    "Track" => self.track(el, None),
                    "Channel" => {
                        self.channel_track(el, el.attr("name").unwrap_or("Channel"), &[], None);
                    }
                    other => self.unknown(other, "the track list"),
                }
            }
        }
        if let Some(arrangement) = root.child("Arrangement") {
            for el in &arrangement.children {
                match el.name.as_str() {
                    "Lanes" => self.lanes(el, Unit::Beats, None),
                    "Markers" | "markers" => self.markers(el),
                    // Read by `transport`.
                    "TempoAutomation" | "TimeSignatureAutomation" => {}
                    other => self.unknown(other, "the arrangement"),
                }
            }
        }
        if let Some(scenes) = root.child("Scenes") {
            let n = scenes.children_named("Scene").count();
            if n > 0 {
                self.report.add(format!(
                    "{n} clip launcher scene{} not imported: Bloom has an arrangement only.",
                    plural(n)
                ));
            }
        }
    }

    fn unknown(&mut self, name: &str, place: &str) {
        self.report.add(format!(
            "A <{name}> in {place} is not something Bloom imports."
        ));
    }

    /// The first tempo and meter; later changes are reported.
    fn transport(&mut self, root: &'a Element) {
        let t = root.child("Transport");
        let tempo_el = t.and_then(|t| t.child("Tempo"));
        let meter_el = t.and_then(|t| t.child("TimeSignature"));
        if let Some(id) = tempo_el.and_then(|e| e.attr("id")) {
            self.targets.insert(id.to_string(), Target::Tempo);
        }
        let mut tempo = tempo_el.and_then(|e| e.num("value"));
        let mut meter = meter_el.and_then(|e| Some((e.num("numerator")?, e.num("denominator")?)));
        let arrangement = root.child("Arrangement");
        if let Some(points) = arrangement.and_then(|a| a.child("TempoAutomation")) {
            let values: Vec<(f64, f64)> = points
                .children
                .iter()
                .filter_map(|p| Some((p.num("time")?, p.num("value")?)))
                .collect();
            if let Some(&(_, first)) = values.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                tempo = Some(first);
                let changes = values.iter().filter(|v| (v.1 - first).abs() > 1e-6).count();
                if changes > 0 {
                    self.report.add(format!(
                        "The tempo changes {changes} time{}; Bloom plays one tempo, {first} BPM. Audio clips keep their timing in seconds, notes and automation keep their beats.",
                        plural(changes)
                    ));
                }
            }
        }
        if let Some(points) = arrangement.and_then(|a| a.child("TimeSignatureAutomation")) {
            let values: Vec<(f64, (f64, f64))> = points
                .children
                .iter()
                .filter_map(|p| {
                    Some((p.num("time")?, (p.num("numerator")?, p.num("denominator")?)))
                })
                .collect();
            if let Some(&(_, first)) = values.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                meter = Some(first);
                let changes = values.iter().filter(|v| v.1 != first).count();
                if changes > 0 {
                    self.report.add(format!(
                        "The time signature changes {changes} time{}; Bloom has one, {}/{}.",
                        plural(changes),
                        first.0,
                        first.1
                    ));
                }
            }
        }
        if let Some(bpm) = tempo {
            let mut t = self.transport.clone();
            t.tempo = bpm;
            match t.check() {
                Ok(()) => self.transport = t,
                Err(e) => self
                    .report
                    .add(format!("The tempo was not imported ({e}); it is 120 BPM.")),
            }
        }
        if let Some((num, den)) = meter {
            let mut t = self.transport.clone();
            (t.num, t.den) = (num as u32, den as u32);
            match t.check() {
                Ok(()) if num.fract() == 0.0 && den.fract() == 0.0 => self.transport = t,
                _ => self.report.add(format!(
                    "The time signature {num}/{den} was not imported; it is 4/4."
                )),
            }
        }
    }

    /// Seconds per beat at the session's tempo.
    fn spb(&self) -> f64 {
        60.0 / self.transport.tempo
    }

    fn beats(&self, v: f64, unit: Unit) -> f64 {
        match unit {
            Unit::Beats => v,
            Unit::Seconds => v / self.spb(),
        }
    }

    fn track(&mut self, el: &'a Element, parent: Option<usize>) {
        let name = el.attr("name").unwrap_or("Track");
        let content: Vec<&str> = el
            .attr("contentType")
            .unwrap_or_default()
            .split_whitespace()
            .collect();
        let nested: Vec<&Element> = el.children_named("Track").collect();
        let group = !nested.is_empty() || content.contains(&"tracks");
        let me = match el.child("Channel") {
            Some(channel) => self.channel_track(
                channel,
                name,
                &content,
                if group { Some(true) } else { None },
            ),
            None if group => Some(self.push(Track::new(0, Kind::Group, name.into()), true)),
            None => {
                self.report.add(format!(
                    "Track ‘{name}’ has no mixer channel; it was imported with Bloom’s defaults."
                ));
                Some(self.push_hint(name, &content))
            }
        };
        let Some(me) = me else {
            if el.child("Channel").and_then(|c| c.attr("role")) == Some("master") {
                self.main_ids.extend(el.attr("id").map(str::to_string));
            }
            for child in nested {
                self.track(child, parent);
            }
            return;
        };
        if let Some(id) = el.attr("id") {
            self.by_xml.insert(id.to_string(), me);
        }
        if let Some(color) = el.attr("color").and_then(palette) {
            self.tracks[me].track.color = Some(color);
        }
        if let Some(p) = parent {
            if self.tracks[me].track.kind == Kind::Return {
                self.report.add(format!(
                    "Return ‘{name}’ was inside group ‘{}’; Bloom keeps returns outside groups, so it is after the other tracks.",
                    self.tracks[p].track.name
                ));
            } else {
                let gid = self.tracks[p].track.id;
                let parent_channel = self.channel_of(p);
                let t = &mut self.tracks[me];
                t.track.group = Some(gid);
                t.parent_channel = parent_channel;
            }
        }
        let parent_for_children = if self.tracks[me].track.kind == Kind::Group {
            Some(me)
        } else {
            if !nested.is_empty() {
                self.report.add(format!(
                    "Track ‘{name}’ holds other tracks but is not a group in Bloom; they are imported beside it."
                ));
            }
            parent
        };
        for child in nested {
            self.track(child, parent_for_children);
        }
    }

    fn channel_of(&self, i: usize) -> Option<String> {
        self.by_xml
            .iter()
            .find(|(k, &v)| {
                v == i
                    && self
                        .ids
                        .get(k.as_str())
                        .is_some_and(|e| e.name == "Channel")
            })
            .map(|(k, _)| k.clone())
    }

    fn push(&mut self, mut track: Track, sure: bool) -> usize {
        track.id = self.next;
        self.next += 1;
        self.tracks.push(Pending {
            track,
            sure,
            destination: None,
            parent_channel: None,
            sends: Vec::new(),
            audio: Vec::new(),
            midi: Vec::new(),
        });
        self.tracks.len() - 1
    }

    /// A regular track whose kind its `contentType` says, if it does.
    fn push_hint(&mut self, name: &str, content: &[&str]) -> usize {
        let (notes, audio) = (content.contains(&"notes"), content.contains(&"audio"));
        let kind = if notes && !audio {
            Kind::Midi
        } else {
            Kind::Audio
        };
        self.push(Track::new(0, kind, name.into()), notes != audio)
    }

    /// The track a mixer channel makes (`group`: the track holds tracks),
    /// or none: the master channel sets the main fader, a VCA is reported.
    fn channel_track(
        &mut self,
        ch: &'a Element,
        name: &str,
        content: &[&str],
        group: Option<bool>,
    ) -> Option<usize> {
        let role = ch.attr("role").unwrap_or("regular");
        let i = match role {
            "master" => {
                self.main_ids.extend(ch.attr("id").map(str::to_string));
                self.master(ch, name);
                return None;
            }
            "vca" => {
                self.report
                    .add(format!("VCA ‘{name}’ was not imported: Bloom has no VCAs."));
                return None;
            }
            _ if group == Some(true) => self.push(Track::new(0, Kind::Group, name.into()), true),
            "effect" => self.push(Track::new(0, Kind::Return, name.into()), true),
            "submix" => {
                self.report.add(format!(
                    "Submix ‘{name}’ holds no tracks; it is an empty group, and tracks routed to it play to Main."
                ));
                self.push(Track::new(0, Kind::Group, name.into()), true)
            }
            _ => self.push_hint(name, content),
        };
        if let Some(id) = ch.attr("id") {
            self.by_xml.insert(id.to_string(), i);
        }
        self.mixer(ch, i);
        Some(i)
    }

    fn master(&mut self, ch: &'a Element, name: &str) {
        if let Some(id) = ch.attr("id") {
            self.main_channel = Some(id.to_string());
        }
        if let Some(v) = ch.child("Volume") {
            if let Some(id) = v.attr("id") {
                self.targets.insert(id.to_string(), Target::Main("volume"));
            }
            if let Some(db) = self.volume_db(v, &format!("Main ‘{name}’")) {
                self.main_db = db;
            }
        }
        if let Some(p) = ch.child("Pan") {
            if let Some(id) = p.attr("id") {
                self.targets.insert(id.to_string(), Target::Main("pan"));
            }
            if normalized(p).is_some_and(|n| (n - 0.5).abs() > 1e-6) {
                self.report.add(format!(
                    "Main ‘{name}’: its pan was not imported (Bloom’s main has none)."
                ));
            }
        }
        if let Some(m) = ch.child("Mute") {
            if let Some(id) = m.attr("id") {
                self.targets.insert(id.to_string(), Target::Main("mute"));
            }
            if m.flag("value") == Some(true) {
                self.report
                    .add(format!("Main ‘{name}’ was muted; Bloom’s main is not."));
            }
        }
        for device in ch
            .child("Devices")
            .map(|d| d.children.as_slice())
            .unwrap_or_default()
        {
            self.report.add(format!(
                "Main ‘{name}’: device ‘{}’ was not imported (Bloom’s main takes no plugins); put it on a group to keep it.",
                device.attr("deviceName").or(device.attr("name")).unwrap_or(&device.name)
            ));
        }
        if ch.child("Sends").is_some_and(|s| !s.children.is_empty()) {
            self.report
                .add(format!("Main ‘{name}’: its sends were not imported."));
        }
    }

    fn mixer(&mut self, ch: &'a Element, i: usize) {
        let name = self.tracks[i].track.name.clone();
        let who = format!("Track ‘{name}’");
        if let Some(v) = ch.child("Volume") {
            if let Some(id) = v.attr("id") {
                self.targets.insert(id.to_string(), Target::Volume(i));
            }
            if let Some(db) = self.volume_db(v, &who) {
                self.tracks[i].track.volume_db = db;
            }
        }
        if let Some(p) = ch.child("Pan") {
            if let Some(id) = p.attr("id") {
                self.targets.insert(id.to_string(), Target::Pan(i));
            }
            if let Some(n) = normalized(p) {
                self.tracks[i].track.pan = automation::pan_value(n as f32);
            }
        }
        if let Some(m) = ch.child("Mute") {
            if let Some(id) = m.attr("id") {
                self.targets.insert(id.to_string(), Target::Mute(i));
            }
            self.tracks[i].track.mute = m.flag("value").unwrap_or(false);
        }
        self.tracks[i].track.solo = ch.flag("solo").unwrap_or(false);
        self.tracks[i].destination = ch.attr("destination").map(str::to_string);
        for send in ch
            .child("Sends")
            .map(|s| s.children.as_slice())
            .unwrap_or_default()
        {
            let Some(to) = send.attr("destination") else {
                self.report.add(format!(
                    "{who}: a send with no destination was not imported."
                ));
                continue;
            };
            let volume = send.child("Volume");
            if let Some(id) = volume.and_then(|v| v.attr("id")) {
                self.targets
                    .insert(id.to_string(), Target::Send(i, to.to_string()));
            }
            if send.child("Enable").and_then(|e| e.flag("value")) == Some(false) {
                self.report.add(format!("{who}: a switched-off send was not imported (Bloom keeps no level for an off send)."));
                continue;
            }
            if send
                .child("Pan")
                .and_then(normalized)
                .is_some_and(|n| (n - 0.5).abs() > 1e-6)
            {
                self.report.add(format!(
                    "{who}: a send’s pan was not imported (Bloom’s sends have none)."
                ));
            }
            let db = volume.and_then(|v| self.send_db(v, &who)).unwrap_or(0.0);
            self.tracks[i].sends.push(RawSend {
                to: to.to_string(),
                db,
                pre: send.attr("type") == Some("pre"),
            });
        }
        let devices: Vec<&Element> = ch
            .child("Devices")
            .map(|d| d.children.iter().collect())
            .unwrap_or_default();
        for device in devices {
            if let Some(insert) = self.device(device, i) {
                self.tracks[i].track.inserts.push(insert);
            }
        }
    }

    /// A volume parameter in dB (−70 is silence); above Bloom's +6 dB
    /// fader top it is reported.
    fn volume_db(&mut self, p: &Element, who: &str) -> Option<f32> {
        let v = p.num("value")?;
        let db = level_db(v, p.attr("unit"), p)?;
        if db > 6.0 + 1e-3 {
            self.report.add(format!(
                "{who}: volume {db:.1} dB is above Bloom’s +6 dB fader top; it is +6 dB."
            ));
            return Some(6.0);
        }
        Some(db.max(-70.0))
    }

    /// A send level in dB; Bloom's sends top out at 0 dB.
    fn send_db(&mut self, p: &Element, who: &str) -> Option<f32> {
        let v = p.num("value")?;
        let db = level_db(v, p.attr("unit"), p)?;
        if db > 1e-3 {
            self.report.add(format!(
                "{who}: a send at {db:.1} dB is above Bloom’s 0 dB send top; it is 0 dB."
            ));
            return Some(0.0);
        }
        Some(db.max(-70.0))
    }

    /// A plugin device as an insert, or a report line.
    fn device(&mut self, el: &'a Element, track: usize) -> Option<Insert> {
        let track_name = self.tracks[track].track.name.clone();
        let name = el
            .attr("deviceName")
            .or(el.attr("name"))
            .unwrap_or(&el.name)
            .to_string();
        let format = match el.name.as_str() {
            "Vst3Plugin" => Format::Vst3,
            "ClapPlugin" => Format::Clap,
            "AuPlugin" => Format::AudioUnit,
            "Vst2Plugin" => {
                self.report.add(format!(
                    "Track ‘{track_name}’: VST2 plugin ‘{name}’ was not imported (Bloom hosts VST3, CLAP and AU)."
                ));
                return None;
            }
            "Equalizer" | "Compressor" | "NoiseGate" | "Limiter" | "BuiltinDevice" | "Device" => {
                self.report.add(format!(
                    "Track ‘{track_name}’: DAWproject’s built-in device ‘{name}’ was not imported; add a Bitdepth plugin in its place."
                ));
                return None;
            }
            other => {
                self.unknown(other, &format!("track ‘{track_name}’’s devices"));
                return None;
            }
        };
        let id = el.attr("deviceID").map(str::trim).filter(|s| !s.is_empty());
        let vendor = el.attr("deviceVendor").unwrap_or_default().to_string();
        let mut state = Vec::new();
        let mut class = id.and_then(class_id);
        if let Some(file) = el.child("State") {
            match self.file(file) {
                Some(bytes) if format == Format::Vst3 && bytes.starts_with(b"VST3") => {
                    match vstpreset(&bytes) {
                        Ok((preset_class, component)) => {
                            class = class.or(preset_class);
                            state = component;
                        }
                        Err(e) => self.report.add(format!(
                            "Track ‘{track_name}’: plugin ‘{name}’’s state could not be read ({e}); it starts from its defaults."
                        )),
                    }
                }
                Some(bytes) => state = bytes,
                None => self.report.add(format!(
                    "Track ‘{track_name}’: plugin ‘{name}’’s state ‘{}’ is not in the file; it starts from its defaults.",
                    file.attr("path").unwrap_or_default()
                )),
            }
        }
        let uid = self.next;
        self.next += 1;
        let mut values = BTreeMap::new();
        if let Some(params) = el.child("Parameters") {
            for p in &params.children {
                if let Some(pid) = p.attr("id") {
                    let what = format!(
                        "plugin ‘{name}’ parameter ‘{}’",
                        p.attr("name").unwrap_or(pid)
                    );
                    let param = p
                        .attr("parameterID")
                        .and_then(|v| v.parse::<u32>().ok())
                        .map(|id| (uid, id));
                    self.targets
                        .insert(pid.to_string(), Target::Device { track, what, param });
                }
                // Listed values apply on top of the state (they are what a
                // state can lag); without a state they are all there is.
                match (p.attr("parameterID").and_then(|v| v.parse::<u32>().ok()), normalized(p)) {
                    (Some(index), Some(n)) => {
                        values.insert(index, n);
                    }
                    _ if state.is_empty() => self.report.add(format!(
                        "Track ‘{track_name}’: plugin ‘{name}’ parameter ‘{}’ has no value Bloom can set.",
                        p.attr("name").unwrap_or_default()
                    )),
                    _ => {}
                }
            }
        }
        if let Some(enabled) = el.child("Enabled") {
            if let Some(eid) = enabled.attr("id") {
                let what = format!("plugin ‘{name}’ on/off");
                self.targets.insert(
                    eid.to_string(),
                    Target::Device {
                        track,
                        what,
                        param: None,
                    },
                );
            }
        }
        let found = self.find_plugin(format, class, &name, &vendor);
        let plugin = match found {
            Some(info) => info.id.to_string(),
            None => {
                let label = match format {
                    Format::Vst3 => "VST3",
                    Format::Clap => "CLAP",
                    Format::AudioUnit => "AU",
                };
                self.report.add(format!(
                    "Track ‘{track_name}’: {label} plugin ‘{name}’{} is not installed here; its insert and state are kept and load once it is.",
                    id.map(|id| format!(" ({id})")).unwrap_or_default()
                ));
                format!(
                    "dawproject:{}:{}",
                    label.to_lowercase(),
                    id.unwrap_or(&name)
                )
            }
        };
        Some(Insert {
            uid,
            plugin,
            stereo_outputs: 1,
            name: found.map_or(name.clone(), |f| f.name.clone()),
            vendor: found.map_or(vendor, |f| f.vendor.clone()),
            bypass: el.child("Enabled").and_then(|e| e.flag("value")) == Some(false),
            state: state.into(),
            values,
            automation: Default::default(),
            mpe_bend: crate::session::MPE_BEND,
        })
    }

    fn find_plugin(
        &self,
        format: Format,
        class: Option<[u8; 16]>,
        name: &str,
        vendor: &str,
    ) -> Option<&'a PluginInfo> {
        let by_class = class.and_then(|class| {
            self.catalog
                .iter()
                .find(|info| bitdepth_plugins::vst3_class(&info.id).is_some_and(|c| c.0 == class))
        });
        by_class.or_else(|| {
            self.catalog.iter().find(|info| {
                info.format == format
                    && info.name.eq_ignore_ascii_case(name)
                    && (vendor.is_empty()
                        || info.vendor.is_empty()
                        || info.vendor.eq_ignore_ascii_case(vendor))
            })
        })
    }

    /// A `File` reference's bytes: from the archive, or (`external`) from
    /// beside the file.
    fn file(&self, file: &Element) -> Option<Vec<u8>> {
        let path = file.attr("path")?;
        if file.flag("external") == Some(true) {
            let p = Path::new(path);
            let p = if p.is_absolute() {
                p.to_path_buf()
            } else {
                self.base?.join(p)
            };
            std::fs::read(p).ok()
        } else {
            self.document.media(path).map(<[u8]>::to_vec)
        }
    }

    fn markers(&mut self, el: &Element) {
        let n = el.children_named("Marker").count();
        if n > 0 {
            self.report.add(format!(
                "{n} arrangement marker{} not imported: Bloom has no markers.",
                plural(n)
            ));
        }
    }

    /// The track a timeline element names (by its track's or channel's
    /// id), else the one it inherits.
    fn track_of(&mut self, el: &Element, inherited: Option<usize>) -> Option<usize> {
        match el.attr("track") {
            None => inherited,
            Some(id) => match self.by_xml.get(id) {
                Some(&i) => Some(i),
                None if self.main_ids.iter().any(|m| m == id) => None,
                None => {
                    self.report.add(format!(
                        "A lane names track ‘{id}’, which was not imported; its contents were skipped."
                    ));
                    None
                }
            },
        }
    }

    fn lanes(&mut self, el: &'a Element, unit: Unit, track: Option<usize>) {
        let unit = Unit::of(el, "timeUnit", unit);
        let track = self.track_of(el, track);
        for child in &el.children {
            let cunit = Unit::of(child, "timeUnit", unit);
            match child.name.as_str() {
                "Lanes" => self.lanes(child, unit, track),
                "Clips" => {
                    let track = self.track_of(child, track);
                    let mut skipped = 0;
                    for clip in child.children_named("Clip") {
                        match track {
                            Some(t) => {
                                self.clip(clip, cunit, t, Window::SONG);
                            }
                            None => skipped += 1,
                        }
                    }
                    if skipped > 0 && child.attr("track").or(el.attr("track")).is_some() {
                        self.report.add(format!(
                            "{skipped} clip{} on the main track not imported: Bloom’s main holds no clips.",
                            plural(skipped)
                        ));
                    } else if skipped > 0 {
                        self.report.add(format!(
                            "{skipped} clip{} on no track not imported.",
                            plural(skipped)
                        ));
                    }
                }
                "Points" => {
                    let track = self.track_of(child, track);
                    self.track_points(child, cunit, track);
                }
                "Markers" | "markers" => self.markers(child),
                "ClipSlot" => self
                    .report
                    .add("A clip launcher slot was not imported: Bloom has an arrangement only."),
                "Notes" | "Audio" | "Warps" | "Video" => self.report.add(format!(
                    "A <{}> lying in a lane outside any clip was not imported.",
                    child.name
                )),
                other => self.unknown(other, "an arrangement lane"),
            }
        }
    }

    /// Lay out `el` (in `unit`) inside `parent` on track `track`; returns
    /// the clips it made, as (is audio, index into the track's list).
    fn clip(
        &mut self,
        el: &'a Element,
        unit: Unit,
        track: usize,
        parent: Window,
    ) -> Vec<(bool, usize)> {
        let who = format!("Track ‘{}’", self.tracks[track].track.name);
        let name = el.attr("name").unwrap_or_default().to_string();
        if el.flag("enable") == Some(false) {
            self.report.add(format!(
                "{who}: clip ‘{name}’ is switched off and was not imported (Bloom has no clip mute)."
            ));
            return Vec::new();
        }
        let Some(time) = el.num("time") else {
            self.report
                .add(format!("{who}: a clip with no time was not imported."));
            return Vec::new();
        };
        let cunit = Unit::of(el, "contentTimeUnit", unit);
        // A reference (an alias clip) plays another clip's content.
        let mut contents: Vec<&'a Element> = Vec::new();
        for c in &el.children {
            if c.name == "Lanes" {
                contents.extend(c.children.iter());
            } else {
                contents.push(c);
            }
        }
        if let Some(reference) = el.attr("reference") {
            match self.ids.get(reference) {
                Some(target) => contents.push(target),
                None => self.report.add(format!(
                    "{who}: clip ‘{name}’ refers to content ‘{reference}’ that is not in the file; it was not imported."
                )),
            }
        }
        let time = self.beats(time, unit);
        let play_start = self.beats(el.num("playStart").unwrap_or(0.0), cunit);
        let duration = match el.num("duration") {
            Some(d) => self.beats(d, unit),
            None => {
                let extent = contents
                    .iter()
                    .map(|c| self.extent(c, cunit))
                    .fold(0.0, f64::max);
                (extent - play_start).max(0.0)
            }
        };
        let play_stop = el.num("playStop").map(|v| self.beats(v, cunit));
        let looped = match (el.num("loopStart"), el.num("loopEnd")) {
            (Some(a), Some(b)) => {
                Some((self.beats(a, cunit), self.beats(b, cunit))).filter(|(a, b)| b - a > EPS)
            }
            _ => None,
        };
        let start = parent.song(time);
        let mut passes = Vec::new();
        match looped {
            Some((loop_start, loop_end)) => {
                let (mut song, mut at, mut left) = (start, play_start, duration);
                while left > EPS && passes.len() < MAX_PASSES {
                    let end = if at < loop_end - EPS {
                        loop_end
                    } else {
                        at + left
                    };
                    let len = (end - at).min(left);
                    passes.push((song, at, len));
                    song += len;
                    left -= len;
                    at = loop_start;
                }
                if left > EPS {
                    self.report.add(format!(
                        "{who}: looped clip ‘{name}’ repeats more than {MAX_PASSES} times; only the first {MAX_PASSES} passes were imported."
                    ));
                }
            }
            None => {
                let len = play_stop.map_or(duration, |stop| duration.min(stop - play_start));
                passes.push((start, play_start, len));
            }
        }
        let windows: Vec<Window> = passes
            .into_iter()
            .map(|(song, at, len)| Window {
                song,
                at,
                from: song.max(parent.from),
                to: (song + len).min(parent.to),
            })
            .filter(|w| w.to > w.from + EPS)
            .collect();
        let fade_unit = Unit::of(el, "fadeTimeUnit", unit);
        let fades = (
            self.beats(el.num("fadeInTime").unwrap_or(0.0), fade_unit),
            self.beats(el.num("fadeOutTime").unwrap_or(0.0), fade_unit),
        );
        let mut made = Vec::new();
        let notes = contents.iter().copied().find(|c| c.name == "Notes");
        let points: Vec<&Element> = contents
            .iter()
            .copied()
            .filter(|c| c.name == "Points")
            .collect();
        if notes.is_some() || !points.is_empty() {
            let (notes, expression) = self.midi_content(notes, &points, cunit, &who);
            for w in &windows {
                let clip = Clip {
                    id: 0,
                    name: if name.is_empty() {
                        self.tracks[track].track.name.clone()
                    } else {
                        name.clone()
                    },
                    file: String::new(),
                    start: w.from,
                    offset: w.first(),
                    length: w.to - w.from,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    notes: notes.clone().into(),
                    expression: expression.clone(),
                    transpose: 0,
                    detune: 0,
                    gain_db: 0.0,
                };
                made.push(self.add_clip(track, clip));
            }
        }
        for audio in contents
            .iter()
            .copied()
            .filter(|c| c.name == "Audio" || c.name == "Warps")
        {
            made.extend(self.audio(audio, cunit, track, &windows, &name));
        }
        for clips in contents.iter().copied().filter(|c| c.name == "Clips") {
            let inner_unit = Unit::of(clips, "timeUnit", cunit);
            for w in &windows {
                for inner in clips.children_named("Clip") {
                    made.extend(self.clip(inner, inner_unit, track, *w));
                }
            }
        }
        for other in contents.iter().filter(|c| {
            !matches!(
                c.name.as_str(),
                "Notes" | "Points" | "Audio" | "Warps" | "Clips"
            )
        }) {
            self.report.add(format!(
                "{who}: clip ‘{name}’ holds a <{}>, which was not imported.",
                other.name
            ));
        }
        // The clip's own fades shape the first and last clip it made.
        if let (Some(&first), Some(&last)) = (made.first(), made.last()) {
            if fades.0 > EPS {
                self.set_fade(track, first, fades.0, true);
            }
            if fades.1 > EPS {
                self.set_fade(track, last, fades.1, false);
            }
        }
        made
    }

    fn set_fade(&mut self, track: usize, (audio, i): (bool, usize), beats: f64, fade_in: bool) {
        let spb = self.spb();
        let t = &mut self.tracks[track];
        let clip = if audio {
            &mut t.audio[i]
        } else {
            &mut t.midi[i]
        };
        let v = if audio { beats * spb } else { beats }.min(clip.length);
        if fade_in {
            clip.fade_in = v;
        } else {
            clip.fade_out = v;
        }
    }

    fn add_clip(&mut self, track: usize, mut clip: Clip) -> (bool, usize) {
        clip.id = self.next_clip;
        self.next_clip += 1;
        let t = &mut self.tracks[track];
        if clip.is_midi() {
            t.midi.push(clip);
            (false, t.midi.len() - 1)
        } else {
            t.audio.push(clip);
            (true, t.audio.len() - 1)
        }
    }

    /// How far a clip's content runs, in content beats (for a clip with
    /// no duration).
    fn extent(&self, c: &Element, unit: Unit) -> f64 {
        match c.name.as_str() {
            "Notes" => {
                let unit = Unit::of(c, "timeUnit", unit);
                c.children_named("Note")
                    .filter_map(|n| Some(self.beats(n.num("time")? + n.num("duration")?, unit)))
                    .fold(0.0, f64::max)
            }
            "Audio" => c
                .num("duration")
                .map_or(0.0, |d| self.beats(d, Unit::Seconds)),
            "Warps" => c
                .children_named("Warp")
                .filter_map(|w| w.num("time"))
                .map(|t| self.beats(t, Unit::of(c, "timeUnit", unit)))
                .fold(0.0, f64::max),
            "Clips" => c
                .children_named("Clip")
                .filter_map(|k| Some(self.beats(k.num("time")? + k.num("duration")?, unit)))
                .fold(0.0, f64::max),
            _ => 0.0,
        }
    }

    /// A clip's notes and controller moves, in content beats.
    fn midi_content(
        &mut self,
        notes: Option<&Element>,
        points: &[&Element],
        unit: Unit,
        who: &str,
    ) -> (Vec<Note>, Vec<Expr>) {
        let mut out = Vec::new();
        let (mut channels, mut releases, mut outside) = (0, 0, 0);
        if let Some(notes) = notes {
            let unit = Unit::of(notes, "timeUnit", unit);
            for n in notes.children_named("Note") {
                let (Some(time), Some(len), Some(key)) =
                    (n.num("time"), n.num("duration"), n.num("key"))
                else {
                    outside += 1;
                    continue;
                };
                if !(0.0..=127.0).contains(&key) {
                    outside += 1;
                    continue;
                }
                channels += usize::from(n.num("channel").is_some_and(|c| c != 0.0));
                releases += usize::from(n.attr("rel").is_some());
                let vel = n.num("vel").unwrap_or(100.0 / 127.0).clamp(0.0, 1.0) as f32;
                let mut note = Note::new(
                    self.beats(time, unit),
                    self.beats(len, unit),
                    key as u8,
                    vel,
                );
                for p in n.children.iter().flat_map(|c| {
                    if c.name == "Lanes" {
                        c.children.iter().collect()
                    } else {
                        vec![c]
                    }
                }) {
                    if p.name != "Points" {
                        self.report.add(format!(
                            "{who}: a note holds a <{}>, which was not imported.",
                            p.name
                        ));
                        continue;
                    }
                    match self.note_curve(p, unit) {
                        Some(curve) if !note.expression.iter().any(|c| c.kind == curve.kind) => {
                            note.expression.push(curve)
                        }
                        _ => self.report.add(format!(
                            "{who}: a note’s {} expression was not imported.",
                            p.child("Target")
                                .and_then(|t| t.attr("expression"))
                                .unwrap_or("unknown")
                        )),
                    }
                }
                out.push(note);
            }
        }
        if channels > 0 {
            self.report.add(format!(
                "{who}: {channels} note{} on MIDI channels other than 1 play on channel 1.",
                plural(channels)
            ));
        }
        if releases > 0 {
            self.report.add(format!(
                "{who}: release velocity of {releases} note{} not kept (Bloom stores note-on velocity only).",
                plural(releases)
            ));
        }
        if outside > 0 {
            self.report.add(format!(
                "{who}: {outside} note{} without a valid time, length or key not imported.",
                plural(outside)
            ));
        }
        out.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        let mut expression = Vec::new();
        for p in points {
            let target = p.child("Target");
            let kind = match target.and_then(|t| t.attr("expression")) {
                Some("channelController") => target
                    .and_then(|t| t.num("controller"))
                    .filter(|c| (0.0..128.0).contains(c))
                    .map(|c| ExprKind::Cc(c as u8)),
                Some("pitchBend") => Some(ExprKind::PitchBend),
                Some("channelPressure") => Some(ExprKind::Pressure),
                _ => None,
            };
            let Some(kind) = kind else {
                self.report.add(format!(
                    "{who}: clip automation of {} was not imported (Bloom’s clips carry controllers, pitch bend and pressure).",
                    target
                        .and_then(|t| t.attr("expression").or(t.attr("parameter")))
                        .unwrap_or("an unknown target")
                ));
                continue;
            };
            let unit = Unit::of(p, "timeUnit", unit);
            let pts = self.points(p, unit);
            let value = |v: f64| match kind {
                ExprKind::PitchBend => (v * 2.0 - 1.0).clamp(-1.0, 1.0) as f32,
                _ => v.clamp(0.0, 1.0) as f32,
            };
            for (k, &(beat, v, hold)) in pts.iter().enumerate() {
                expression.push(Expr {
                    beat,
                    kind,
                    value: value(v),
                });
                // A ramp becomes steps: Bloom's clip expression holds each value.
                if let Some(&(next, nv, _)) = pts.get(k + 1).filter(|_| !hold) {
                    let mut b = beat + STEP;
                    while b < next - EPS && (nv - v).abs() > EPS {
                        let t = (b - beat) / (next - beat);
                        expression.push(Expr {
                            beat: b,
                            kind,
                            value: value(v + (nv - v) * t),
                        });
                        b += STEP;
                    }
                }
            }
        }
        expression.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        (out, expression)
    }

    /// A note's own expression curve, in beats from its start.
    fn note_curve(&self, p: &Element, unit: Unit) -> Option<NoteCurve> {
        let kind = match p.child("Target")?.attr("expression")? {
            "transpose" => NoteExprKind::Pitch,
            "timbre" => NoteExprKind::Timbre,
            "pressure" | "polyPressure" => NoteExprKind::Pressure,
            _ => return None,
        };
        let points = self
            .points(p, Unit::of(p, "timeUnit", unit))
            .into_iter()
            .map(|(beat, v, _)| [beat.max(0.0) as f32, kind.clamp(v as f32)])
            .collect();
        Some(NoteCurve { kind, points })
    }

    /// `Points` as (beat, value, holds until the next) in time order.
    fn points(&self, p: &Element, unit: Unit) -> Vec<(f64, f64, bool)> {
        let mut out: Vec<(f64, f64, bool)> = p
            .children
            .iter()
            .filter(|c| c.name.ends_with("Point"))
            .filter_map(|c| {
                let v = match c.attr("value")? {
                    "true" => 1.0,
                    "false" => 0.0,
                    v => v.trim().parse::<f64>().ok().filter(|v| v.is_finite())?,
                };
                Some((
                    self.beats(c.num("time")?, unit),
                    v,
                    c.attr("interpolation") == Some("hold") || c.name != "RealPoint",
                ))
            })
            .collect();
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }

    /// Audio content shown through `windows`.
    fn audio(
        &mut self,
        el: &'a Element,
        unit: Unit,
        track: usize,
        windows: &[Window],
        name: &str,
    ) -> Vec<(bool, usize)> {
        let who = format!("Track ‘{}’", self.tracks[track].track.name);
        let spb = self.spb();
        // Content beat → seconds into the file.
        let (audio, warps): (Option<&Element>, Vec<(f64, f64)>) = if el.name == "Warps" {
            let time_unit = Unit::of(el, "timeUnit", unit);
            let content_unit = Unit::of(el, "contentTimeUnit", Unit::Seconds);
            let mut w: Vec<(f64, f64)> = el
                .children_named("Warp")
                .filter_map(|w| {
                    let content = w.num("contentTime")?;
                    let seconds = match content_unit {
                        Unit::Seconds => content,
                        Unit::Beats => content * spb,
                    };
                    Some((self.beats(w.num("time")?, time_unit), seconds))
                })
                .collect();
            w.sort_by(|a, b| a.0.total_cmp(&b.0));
            let inner = el.children.iter().find(|c| c.name == "Audio");
            if el
                .children
                .iter()
                .any(|c| matches!(c.name.as_str(), "Warps" | "Clips" | "Notes"))
            {
                self.report.add(format!("{who}: clip ‘{name}’ warps content other than an audio file; only the audio was imported."));
            }
            (inner, w)
        } else {
            (Some(el), Vec::new())
        };
        let Some(audio) = audio else {
            self.report.add(format!(
                "{who}: clip ‘{name}’ warps no audio file; it was not imported."
            ));
            return Vec::new();
        };
        let Some(file) = audio.child("File").filter(|f| f.attr("path").is_some()) else {
            self.report.add(format!(
                "{who}: clip ‘{name}’ names no audio file; it was not imported."
            ));
            return Vec::new();
        };
        let path = file.attr("path").unwrap_or_default().to_string();
        let source = if file.flag("external") == Some(true) {
            Source::External(path.clone())
        } else {
            Source::Embedded(path.clone())
        };
        let index = match self.sources.iter().position(|s| *s == source) {
            Some(i) => i,
            None => {
                self.sources.push(source);
                self.sources.len() - 1
            }
        };
        let to_file = |c: f64| -> f64 {
            match warps.len() {
                0 => c * spb,
                1 => warps[0].1 + (c - warps[0].0) * spb,
                n => {
                    let k = warps.partition_point(|w| w.0 <= c).clamp(1, n - 1);
                    let (a, b) = (warps[k - 1], warps[k]);
                    if b.0 - a.0 <= EPS {
                        b.1
                    } else {
                        a.1 + (c - a.0) * (b.1 - a.1) / (b.0 - a.0)
                    }
                }
            }
        };
        let stretched = warps.windows(2).any(|w| {
            let span = w[1].0 - w[0].0;
            span > EPS && ((w[1].1 - w[0].1) / span / spb - 1.0).abs() > 1e-3
        });
        if stretched {
            self.report.add(format!(
                "{who}: clip ‘{name}’ is time-stretched; Bloom has no stretching, so it plays at the file’s own speed from where it starts."
            ));
        }
        let file_seconds = audio.num("duration");
        let clip_name = if name.is_empty() {
            Path::new(&path)
                .file_stem()
                .map_or_else(|| "Audio".into(), |s| s.to_string_lossy().into_owned())
        } else {
            name.to_string()
        };
        let mut made = Vec::new();
        for w in windows {
            let mut start = w.from;
            let mut offset = to_file(w.first());
            let mut length = (w.to - w.from) * spb;
            if offset < 0.0 {
                // Silence before the file starts: the clip starts with the file.
                start -= offset / spb;
                length += offset;
                offset = 0.0;
            }
            if let Some(total) = file_seconds {
                length = length.min(total - offset);
            }
            if length <= EPS {
                continue;
            }
            let clip = Clip {
                id: 0,
                name: clip_name.clone(),
                file: format!("#{index}"),
                start,
                offset,
                length,
                fade_in: 0.0,
                fade_out: 0.0,
                notes: Default::default(),
                expression: Vec::new(),
                transpose: 0,
                detune: 0,
                gain_db: 0.0,
            };
            made.push(self.add_clip(track, clip));
        }
        made
    }

    /// Automation on a track's lane.
    fn track_points(&mut self, p: &Element, unit: Unit, track: Option<usize>) {
        let target = p.child("Target");
        let Some(param) = target.and_then(|t| t.attr("parameter")) else {
            let what = target
                .and_then(|t| t.attr("expression"))
                .unwrap_or("an unknown target");
            let on = track.map_or("the main track".to_string(), |t| {
                format!("track ‘{}’", self.tracks[t].track.name)
            });
            self.report.add(format!(
                "Automation of {what} on {on} was not imported: Bloom keeps controller moves in MIDI clips."
            ));
            return;
        };
        let unit = Unit::of(p, "timeUnit", unit);
        let pts = self.points(p, unit);
        let parameter = self.ids.get(param).copied();
        let points_unit = p.attr("unit").or(parameter.and_then(|e| e.attr("unit")));
        // A plugin parameter waits on its insert, by the plugin's own id,
        // until the loaded plugin says which lane that is.
        let mut waiting = None;
        let (i, bloom, norm): (usize, Param, Norm) = match self.targets.get(param).cloned() {
            Some(Target::Volume(i)) => {
                let unit = points_unit.map(str::to_string);
                let el = parameter.cloned().unwrap_or_default();
                (
                    i,
                    Param::Volume,
                    Box::new(move |v| {
                        level_db(v, unit.as_deref(), &el).map(automation::volume_norm)
                    }),
                )
            }
            Some(Target::Pan(i)) => {
                let el = parameter.cloned().unwrap_or_default();
                (
                    i,
                    Param::Pan,
                    Box::new(move |v| Some(normalize(v, &el) as f32)),
                )
            }
            Some(Target::Send(i, to)) => {
                let Some(ret) = self.by_xml.get(&to).map(|&r| self.tracks[r].track.id) else {
                    self.report.add(format!(
                        "Track ‘{}’: automation of a send to a track Bloom has no return for was not imported.",
                        self.tracks[i].track.name
                    ));
                    return;
                };
                let unit = points_unit.map(str::to_string);
                let el = parameter.cloned().unwrap_or_default();
                (
                    i,
                    Param::Send(ret),
                    Box::new(move |v| level_db(v, unit.as_deref(), &el).map(automation::send_norm)),
                )
            }
            Some(Target::Mute(i)) => {
                self.report.add(format!("Track ‘{}’: mute automation was not imported (Bloom automates volume, pan, sends and plugins).", self.tracks[i].track.name));
                return;
            }
            Some(Target::Main(what)) => {
                self.report.add(format!(
                    "Main {what} automation was not imported (Bloom’s main has none)."
                ));
                return;
            }
            Some(Target::Tempo) => {
                self.report
                    .add("Tempo automation on a lane was not imported; Bloom plays one tempo.");
                return;
            }
            Some(Target::Device {
                track,
                what,
                param: Some((uid, id)),
            }) => {
                waiting = Some((uid, id, what));
                let el = parameter.cloned().unwrap_or_default();
                (
                    track,
                    Param::Plugin {
                        insert: uid,
                        index: 0,
                    },
                    Box::new(move |v| Some(normalize(v, &el) as f32)),
                )
            }
            Some(Target::Device { track, what, .. }) => {
                self.report.add(format!(
                    "Track ‘{}’: automation of {what} was not imported (Bloom automates plugin parameters, not its on/off).",
                    self.tracks[track].track.name
                ));
                return;
            }
            None => {
                self.report.add(format!(
                    "Automation of ‘{}’ was not imported: Bloom has nothing it maps to.",
                    parameter.and_then(|e| e.attr("name")).unwrap_or(param)
                ));
                return;
            }
        };
        let who = format!("Track ‘{}’", self.tracks[i].track.name);
        let mut bps: Vec<Bp> = Vec::new();
        for (k, &(beat, v, hold)) in pts.iter().enumerate() {
            let Some(value) = norm(v) else { continue };
            bps.push(Bp {
                beat,
                value,
                curve: 0.0,
            });
            // A hold keeps the value up to the next point: a step there.
            if let Some(&(next, _, _)) = pts.get(k + 1).filter(|_| hold) {
                bps.push(Bp {
                    beat: next,
                    value,
                    curve: 0.0,
                });
            }
        }
        if bps.len() > MAX_POINTS {
            let what = waiting
                .as_ref()
                .map_or_else(|| bloom.label(&[]), |w| w.2.clone());
            self.report.add(format!(
                "{who}: automation of {what} has {} points; Bloom keeps the first {MAX_POINTS}.",
                bps.len()
            ));
            bps.truncate(MAX_POINTS);
        }
        if bps.is_empty() {
            return;
        }
        let t = &mut self.tracks[i].track;
        if let Some((uid, id, _)) = waiting {
            if let Some(ins) = t.inserts.iter_mut().find(|ins| ins.uid == uid) {
                ins.automation.insert(id, bps);
            }
            return;
        }
        t.envelope_mut(bloom).points = bps;
        if !t.lanes.contains(&bloom) {
            t.lanes.push(bloom);
        }
    }

    /// Resolve what needed every track: kinds, sends, routing; then the
    /// session.
    fn finish(mut self) -> Result<(Session, ImportReport, Vec<Source>), String> {
        let spb = self.spb();
        let kinds: Vec<(u32, Kind)> = self
            .tracks
            .iter()
            .map(|t| (t.track.id, t.track.kind))
            .collect();
        let channel_owner: HashMap<String, usize> = self.by_xml.clone();
        let mut pre: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
        for i in 0..self.tracks.len() {
            let who = format!("Track ‘{}’", self.tracks[i].track.name);
            // Kind: what the structure said, else what the clips are.
            let p = &mut self.tracks[i];
            if !p.sure && matches!(p.track.kind, Kind::Audio | Kind::Midi) {
                p.track.kind = if !p.midi.is_empty() && p.audio.is_empty() {
                    Kind::Midi
                } else {
                    Kind::Audio
                };
            }
            let (audio, midi) = (std::mem::take(&mut p.audio), std::mem::take(&mut p.midi));
            let kind = p.track.kind;
            let (keep, drop, what) = match kind {
                Kind::Audio => (audio, midi, "MIDI"),
                Kind::Midi => (midi, audio, "audio"),
                Kind::Group | Kind::Return => {
                    let n = audio.len() + midi.len();
                    if n > 0 {
                        self.report.add(format!(
                            "{who}: {n} clip{} on a {} track not imported (Bloom’s {}s hold no clips).",
                            plural(n),
                            if kind == Kind::Group { "group" } else { "return" },
                            if kind == Kind::Group { "group" } else { "return" },
                        ));
                    }
                    (Vec::new(), Vec::new(), "")
                }
            };
            if !drop.is_empty() {
                self.report.add(format!(
                    "{who}: {} {what} clip{} not imported (a Bloom track holds audio or MIDI, not both).",
                    drop.len(),
                    plural(drop.len())
                ));
            }
            let mut clips = keep;
            clips.sort_by(|a, b| a.start.total_cmp(&b.start));
            // Bloom's audio clips never overlap: an earlier one ends where the next starts.
            if kind == Kind::Audio {
                let mut trimmed = 0;
                for k in 1..clips.len() {
                    let next = clips[k].start;
                    let c = &mut clips[k - 1];
                    if c.end(self.transport.tempo) > next + EPS {
                        c.length = ((next - c.start) * spb).max(0.0);
                        c.fade_out = c.fade_out.min(c.length);
                        trimmed += 1;
                    }
                }
                clips.retain(|c| c.length > EPS);
                if trimmed > 0 {
                    self.report.add(format!(
                        "{who}: {trimmed} overlapping audio clip{} cut where the next one starts (Bloom plays one clip at a time per track).",
                        plural(trimmed)
                    ));
                }
            }
            self.tracks[i].track.clips = clips.into();
            // Routing: to Main or to its group is what Bloom does.
            if let Some(dest) = self.tracks[i].destination.clone() {
                let to_main = self.main_channel.as_deref() == Some(dest.as_str());
                let to_group = self.tracks[i].parent_channel.as_deref() == Some(dest.as_str());
                if !to_main && !to_group {
                    let target = channel_owner
                        .get(&dest)
                        .map_or(dest.clone(), |&t| self.tracks[t].track.name.clone());
                    let plays = if self.tracks[i].track.group.is_some() {
                        "its group"
                    } else {
                        "Main"
                    };
                    self.report.add(format!(
                        "{who} is routed to ‘{target}’; in Bloom it plays to {plays}."
                    ));
                }
            }
            // Sends: by return id.
            for send in std::mem::take(&mut self.tracks[i].sends) {
                let ret = channel_owner
                    .get(&send.to)
                    .copied()
                    .filter(|&r| kinds[r].1 == Kind::Return);
                let Some(r) = ret else {
                    self.report.add(format!(
                        "{who}: a send to a channel that is not a return was not imported."
                    ));
                    continue;
                };
                let rid = kinds[r].0;
                if send.db > -70.0 {
                    self.tracks[i].track.sends.insert(rid, send.db);
                }
                let e = pre.entry(rid).or_default();
                if send.pre {
                    e.0 += 1;
                } else {
                    e.1 += 1;
                }
            }
        }
        for (rid, (pre_n, post_n)) in pre {
            let Some(r) = self.tracks.iter_mut().find(|t| t.track.id == rid) else {
                continue;
            };
            r.track.pre = pre_n > post_n;
            if pre_n > 0 && post_n > 0 {
                self.report.add(format!(
                    "Return ‘{}’ is fed by {pre_n} pre-fader and {post_n} post-fader send{}; Bloom feeds a return one way, so all are {}.",
                    r.track.name,
                    plural(post_n),
                    if r.track.pre { "pre-fader" } else { "post-fader" }
                ));
            }
        }
        // Returns after the rest: Bloom keeps them out of groups.
        let (returns, rest): (Vec<Pending>, Vec<Pending>) = self
            .tracks
            .into_iter()
            .partition(|p| p.track.kind == Kind::Return);
        let tracks: Vec<Track> = rest.into_iter().chain(returns).map(|p| p.track).collect();
        crate::session::groups::check(&tracks)?;
        let session = Session {
            next: self.next,
            next_clip: self.next_clip,
            transport: self.transport,
            main_db: self.main_db,
            tracks: tracks.into(),
            ..Session::default()
        };
        // An alias clip repeats its original's lines: each is said once.
        let mut seen = std::collections::HashSet::new();
        self.report.items.retain(|line| seen.insert(line.clone()));
        Ok((session, self.report, self.sources))
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// A parameter's value as 0…1 of its range (its `min`/`max`, else taken
/// as already normalized).
fn normalized(p: &Element) -> Option<f64> {
    if p.name == "BoolParameter" {
        return p.flag("value").map(|b| if b { 1.0 } else { 0.0 });
    }
    let v = p.num("value")?;
    Some(normalize(v, p))
}

fn normalize(v: f64, p: &Element) -> f64 {
    match (p.num("min"), p.num("max"), p.num("count")) {
        (Some(lo), Some(hi), _) if hi > lo => ((v - lo) / (hi - lo)).clamp(0.0, 1.0),
        (_, _, Some(n)) if n > 1.0 => (v / (n - 1.0)).clamp(0.0, 1.0),
        _ => v.clamp(0.0, 1.0),
    }
}

/// A level in dB from its DAWproject unit: `linear` gain (Bitwig's
/// faders), `decibel`, or `normalized` (read as Bloom's fader law).
fn level_db(v: f64, unit: Option<&str>, p: &Element) -> Option<f32> {
    Some(match unit {
        Some("decibel") => v as f32,
        Some("normalized") | Some("percent") => {
            let n = if unit == Some("percent") {
                v / 100.0
            } else {
                normalize(v, p)
            };
            automation::volume_db(n as f32)
        }
        _ if v <= 0.0 => -70.0,
        _ => (20.0 * v.log10()) as f32,
    })
}

/// The nearest of Bloom's track colours to `#rrggbb`.
fn palette(hex: &str) -> Option<u8> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let c = u32::from_str_radix(hex, 16).ok()?;
    let (r, g, b) = (
        (c >> 16) as i32 & 255,
        (c >> 8) as i32 & 255,
        c as i32 & 255,
    );
    crate::theme::PALETTE
        .iter()
        .enumerate()
        .min_by_key(|(_, p)| {
            let (dr, dg, db) = (
                i32::from(p.r()) - r,
                i32::from(p.g()) - g,
                i32::from(p.b()) - b,
            );
            dr * dr + dg * dg + db * db
        })
        .map(|(i, _)| i as u8)
}

/// A VST3 class id written as 32 hex digits (dashes and braces allowed).
fn class_id(text: &str) -> Option<[u8; 16]> {
    let digits: String = text.chars().filter(char::is_ascii_hexdigit).collect();
    let parsed: bitdepth_plugins::ClassId = digits.parse().ok()?;
    Some(parsed.0)
}

/// A `.vstpreset`: its class id and its component state (the `Comp`
/// chunk), which is what Bloom stores for a VST3 insert.
fn vstpreset(bytes: &[u8]) -> Result<(Option<[u8; 16]>, Vec<u8>), String> {
    let at = |o: usize, n: usize| bytes.get(o..o + n).ok_or("it is cut short");
    let int =
        |o: usize| -> Result<i64, &str> { Ok(i64::from_le_bytes(at(o, 8)?.try_into().unwrap())) };
    if at(0, 4)? != b"VST3" {
        return Err("it is not a .vstpreset".into());
    }
    let class = std::str::from_utf8(at(8, 32)?).ok().and_then(class_id);
    let list = usize::try_from(int(40)?).map_err(|_| "bad chunk list")?;
    if at(list, 4)? != b"List" {
        return Err("it has no chunk list".into());
    }
    let count = i32::from_le_bytes(at(list + 4, 4)?.try_into().unwrap()).max(0) as usize;
    for k in 0..count {
        let entry = list + 8 + k * 20;
        if at(entry, 4)? == b"Comp" {
            let offset = usize::try_from(int(entry + 4)?).map_err(|_| "bad chunk")?;
            let size = usize::try_from(int(entry + 12)?).map_err(|_| "bad chunk")?;
            return Ok((class, at(offset, size)?.to_vec()));
        }
    }
    Err("it holds no component state".into())
}

/// A folder name from free text: no path separators or control characters.
fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "DAWproject".into()
    } else {
        cleaned.chars().take(100).collect()
    }
}

/// Import the `.dawproject` at `source` as a new project folder under
/// `projects_root`: map it, bring its audio in at `rate` Hz (decoded and
/// converted, as File › Import does), and write the session and
/// `Import report.txt`. The folder appears whole or not at all.
pub fn write_project(
    source: &Path,
    projects_root: &Path,
    catalog: &[PluginInfo],
    rate: u32,
) -> Result<(PathBuf, Mapped), String> {
    let document = super::read(source)?;
    let mut mapped = map(&document, source.parent(), catalog)?;
    std::fs::create_dir_all(projects_root)
        .map_err(|e| format!("could not make {}: {e}", projects_root.display()))?;
    let stem = mapped.title.clone().unwrap_or_else(|| {
        source
            .file_stem()
            .map_or_else(|| "DAWproject".into(), |s| s.to_string_lossy().into_owned())
    });
    let from = if mapped.application.trim().is_empty() {
        "DAWproject".to_string()
    } else {
        safe_name(&mapped.application)
    };
    let base = format!("{} (from {from})", safe_name(&stem));
    let (dest, staging) = (1..)
        .map(|n| {
            let name = if n == 1 {
                base.clone()
            } else {
                format!("{base} {n}")
            };
            (
                projects_root.join(&name),
                projects_root.join(format!(".{name}.importing")),
            )
        })
        .find(|(d, s)| !d.exists() && !s.exists())
        .expect("some name is free");
    let result = (|| {
        std::fs::create_dir(&staging)
            .map_err(|e| format!("could not make {}: {e}", staging.display()))?;
        // Outside the project, so the import always takes its own copy.
        let unpacked = staging.with_extension("unpacking");
        let mut files: Vec<Option<String>> = Vec::new();
        for s in &mapped.sources {
            let (path, label) = match s {
                Source::Embedded(name) => match document.media(name) {
                    Some(bytes) => {
                        let file = Path::new(name).file_name().unwrap_or_default();
                        let to = unpacked.join(files.len().to_string()).join(file);
                        std::fs::create_dir_all(to.parent().unwrap())
                            .and_then(|()| std::fs::write(&to, bytes))
                            .map_err(|e| format!("could not unpack {name}: {e}"))?;
                        (Some(to), name.clone())
                    }
                    None => (None, name.clone()),
                },
                Source::External(name) => {
                    let p = Path::new(name);
                    let p = if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        source.parent().unwrap_or(Path::new(".")).join(p)
                    };
                    (Some(p).filter(|p| p.is_file()), name.clone())
                }
            };
            let imported = match path {
                Some(p) => crate::projects::import::import(&staging, &p, rate)
                    .map(|a| a.file)
                    .map_err(|e| {
                        mapped.report.add(format!(
                            "Audio file ‘{label}’ could not be read ({e}); its clips are offline."
                        ));
                    })
                    .ok(),
                None => {
                    mapped.report.add(format!("Audio file ‘{label}’ was not found; its clips are offline until you relink it."));
                    None
                }
            };
            files.push(imported);
        }
        for t in mapped.session.tracks.iter_mut() {
            for c in t.clips.iter_mut().filter(|c| c.file.starts_with('#')) {
                let i: usize = c.file[1..].parse().unwrap_or(usize::MAX);
                c.file = match files.get(i) {
                    Some(Some(file)) => file.clone(),
                    _ => {
                        let label = match mapped.sources.get(i) {
                            Some(Source::Embedded(n) | Source::External(n)) => n.as_str(),
                            None => "audio",
                        };
                        let name = Path::new(label)
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy();
                        format!("{}/{name}", crate::projects::import::FOLDER)
                    }
                };
            }
        }
        crate::projects::write(&staging, &mapped.session)?;
        std::fs::write(staging.join("Import report.txt"), mapped.report.text())
            .map_err(|e| format!("could not write the import report: {e}"))?;
        std::fs::rename(&staging, &dest)
            .map_err(|e| format!("could not finish {}: {e}", dest.display()))
    })();
    let _ = std::fs::remove_dir_all(staging.with_extension("unpacking"));
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map(|()| (dest, mapped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/dawproject/fixtures")
    }

    fn import(name: &str) -> (Session, ImportReport, PathBuf) {
        let root = crate::projects::scratch(&format!("dawproject-{name}"));
        let file = fixtures().join("target").join(format!("{name}.dawproject"));
        let (dir, mapped) = write_project(&file, &root, &[], 44_100).unwrap();
        let session = crate::projects::read(&dir).unwrap();
        (session, mapped.report, dir)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// Every example the reference library writes imports, and its report
    /// says exactly what did not map. `UPDATE_SNAPSHOTS=1` accepts a change.
    #[test]
    fn every_reference_example_imports_with_its_expected_report() {
        let mut names: Vec<String> = std::fs::read_dir(fixtures().join("target"))
            .unwrap()
            .filter_map(|e| {
                let p = e.unwrap().path();
                (p.extension()? == "dawproject")
                    .then(|| p.file_stem().unwrap().to_string_lossy().into_owned())
            })
            .collect();
        names.sort();
        assert_eq!(names.len(), 20);
        let mut wrong = Vec::new();
        for name in &names {
            let (_, report, dir) = import(name);
            assert_eq!(
                std::fs::read_to_string(dir.join("Import report.txt")).unwrap(),
                report.text()
            );
            let golden = fixtures().join("target").join(format!("{name}.report.txt"));
            if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
                std::fs::write(&golden, report.text()).unwrap();
            } else if std::fs::read_to_string(&golden).ok().as_deref() != Some(&report.text()) {
                wrong.push(format!("{name}:\n{}", report.text()));
            }
        }
        assert!(
            wrong.is_empty(),
            "reports differ (UPDATE_SNAPSHOTS=1 accepts):\n{}",
            wrong.join("\n")
        );
    }

    #[test]
    fn a_raw_audio_clip_in_seconds_keeps_its_offset_and_end() {
        let (s, report, dir) = import("AudioRAW_SECONDSOffset");
        assert_eq!(s.transport.tempo, 155.0);
        assert_eq!(s.tracks.len(), 1);
        let t = &s.tracks[0];
        assert_eq!((t.kind, t.name.as_str()), (Kind::Audio, "Audio"));
        let c = &t.clips[0];
        assert!(
            close(c.start, 0.0) && close(c.offset, 1.0) && close(c.length, 2.097),
            "{c:?}"
        );
        assert!(dir.join(&c.file).is_file(), "{}", c.file);
        assert!(report.items.is_empty(), "{report:?}");
    }

    #[test]
    fn an_identity_warp_maps_without_a_stretch_and_keeps_offset_and_fades() {
        let spb = 60.0 / 155.0;
        let (s, report, _) = import("AudioWARPEDOffset");
        let c = &s.tracks[0].clips[0];
        // The warp's own rate (8 beats over the 3.097 s file) places a beat in.
        let warp = 3.097 / 8.0;
        assert!(
            close(c.offset, warp) && close(c.length, 3.097 - warp),
            "{c:?}"
        );
        assert!(!report.text().contains("stretched"), "{report:?}");
        let (s, _, _) = import("AudioWARPEDWithFades");
        let c = &s.tracks[0].clips[0];
        assert!(
            close(c.fade_in, 0.25 * spb) && close(c.fade_out, 0.25 * spb),
            "{c:?}"
        );
        let (s, _, _) = import("AudioRAW_BEATSClipstart");
        assert!(close(s.tracks[0].clips[0].start, 1.0));
    }

    #[test]
    fn a_relative_external_file_is_found_beside_the_project_and_an_absolute_missing_one_is_reported(
    ) {
        let (s, report, dir) = import("AudioFILE_WITH_RELATIVE_PATH");
        assert!(dir.join(&s.tracks[0].clips[0].file).is_file());
        assert!(report.items.is_empty(), "{report:?}");
        let (s, report, _) = import("AudioFILE_WITH_ABSOLUTE_PATH");
        assert_eq!(s.tracks[0].clips.len(), 1);
        assert!(report.text().contains("was not found"), "{report:?}");
    }

    #[test]
    fn controller_and_pitch_bend_points_in_a_clip_become_its_expression() {
        let (s, _, _) = import("MIDI-CC1-AutomationInClips");
        let t = &s.tracks[0];
        assert_eq!(t.kind, Kind::Midi);
        let x = &t.clips[0].expression;
        let at = |beat: f64| {
            x.iter()
                .rev()
                .find(|e| e.beat <= beat + 1e-9)
                .unwrap()
                .value
        };
        assert!(x.iter().all(|e| e.kind == ExprKind::Cc(1)));
        assert_eq!(
            (at(0.0), at(1.0), at(4.0), at(7.5), at(8.0)),
            (0.0, 0.0, 1.0, 1.0, 0.5)
        );
        assert!((at(1.5) - 0.25).abs() < 0.02, "a ramp becomes steps");
        let (s, _, _) = import("MIDI-PitchBend-AutomationInClips");
        let x = &s.tracks[0].clips[0].expression;
        assert!(x.iter().all(|e| e.kind == ExprKind::PitchBend));
        assert_eq!(
            (x[0].value, x.iter().find(|e| e.beat == 4.0).unwrap().value),
            (-1.0, 1.0)
        );
    }

    #[test]
    fn alias_clips_volume_automation_and_the_master_map_from_the_complex_example() {
        let (s, report, _) = import("test-complex");
        assert_eq!(s.tracks.len(), 3);
        let t = &s.tracks[0];
        let starts: Vec<f64> = t.clips.iter().map(|c| c.start).collect();
        assert_eq!(starts, [0.0, 32.0]);
        assert_eq!(t.clips[0].notes, t.clips[1].notes);
        assert_eq!(t.clips[1].notes.len(), 8);
        let e = t.envelope(Param::Volume).unwrap();
        assert_eq!(
            e.points
                .iter()
                .map(|p| (p.beat, p.value))
                .collect::<Vec<_>>(),
            [(0.0, 0.0), (8.0, automation::volume_norm(0.0))]
        );
        let text = report.text();
        assert!(text.contains("2 arrangement markers"), "{text}");
        assert!(text.contains("device ‘Limiter’"), "{text}");
    }

    /// A VST3 preset: header, the component chunk, the chunk list.
    fn preset(class: &str, comp: &[u8]) -> Vec<u8> {
        let mut b = b"VST3".to_vec();
        b.extend(1i32.to_le_bytes());
        b.extend(class.as_bytes());
        let list = 48 + comp.len();
        b.extend((list as i64).to_le_bytes());
        b.extend(comp);
        b.extend(b"List");
        b.extend(1i32.to_le_bytes());
        b.extend(b"Comp");
        b.extend(48i64.to_le_bytes());
        b.extend((comp.len() as i64).to_le_bytes());
        b
    }

    const CLASS: &str = "0123456789ABCDEF0123456789ABCDEF";

    const SONG: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<Project version="1.0">
  <Application name="Bitwig Studio" version="5.2"/>
  <Transport>
    <Tempo unit="bpm" value="100" id="tempo"/>
    <TimeSignature numerator="3" denominator="4" id="sig"/>
  </Transport>
  <Structure>
    <Track contentType="tracks" id="g" name="Drums" color="#ff5c5c">
      <Channel role="submix" destination="m" id="gc">
        <Volume unit="linear" value="0.5" id="gv"/>
      </Channel>
      <Track contentType="notes" id="k" name="Kit">
        <Channel role="regular" destination="gc" solo="true" id="kc">
          <Devices>
            <Vst3Plugin deviceID="0123456789abcdef0123456789abcdef" deviceName="Drum Thing" deviceRole="instrument" id="dev">
              <Parameters><RealParameter parameterID="7" name="Cutoff" unit="normalized" value="0.3" id="cut"/></Parameters>
              <Enabled value="false" id="en"/>
              <State path="plugins/kit.vstpreset"/>
            </Vst3Plugin>
            <ClapPlugin deviceID="com.example.lost" deviceName="Lost Synth" deviceRole="audioFX" id="lost">
              <State path="plugins/lost.clap-preset"/>
            </ClapPlugin>
            <Equalizer deviceName="EQ" deviceRole="audioFX" id="eq"/>
          </Devices>
          <Mute value="true" id="km"/>
          <Pan unit="normalized" value="0.25" min="0" max="1" id="kp"/>
          <Volume unit="linear" value="1" id="kv"/>
          <Sends>
            <Send destination="rc" type="pre" id="s1"><Volume unit="linear" value="0.5" id="s1v"/></Send>
          </Sends>
        </Channel>
      </Track>
      <Track contentType="audio" id="r" name="Room Return">
        <Channel role="effect" destination="m" id="rc"><Volume unit="linear" value="1" id="rv"/></Channel>
      </Track>
    </Track>
    <Track contentType="audio" id="a" name="Loop">
      <Channel role="regular" destination="elsewhere" id="ac">
        <Volume unit="linear" value="4" id="av"/>
        <Sends>
          <Send destination="rc" type="post" id="s2"><Volume unit="linear" value="1" id="s2v"/></Send>
        </Sends>
      </Channel>
    </Track>
    <Track contentType="audio notes" id="mt" name="Master">
      <Channel role="master" id="m"><Volume unit="linear" value="0.5" id="mv"/></Channel>
    </Track>
  </Structure>
  <Arrangement id="arr">
    <Lanes timeUnit="beats" id="l0">
      <Lanes track="k" id="l1">
        <Clips id="c1">
          <Clip time="4" duration="6" playStart="0" loopStart="0" loopEnd="2" name="Groove">
            <Notes id="n1">
              <Note time="0" duration="0.5" channel="0" key="36" vel="0.9"/>
              <Note time="1" duration="0.5" channel="9" key="38" vel="0.7">
                <Points id="np"><Target expression="transpose"/><RealPoint time="0" value="0"/><RealPoint time="0.5" value="2"/></Points>
              </Note>
            </Notes>
          </Clip>
          <Clip time="20" duration="2" enable="false" name="Muted"><Notes id="n2"/></Clip>
        </Clips>
        <Points track="k" id="p1">
          <Target parameter="kv"/>
          <RealPoint time="0" value="1" interpolation="hold"/>
          <RealPoint time="4" value="0.5" interpolation="linear"/>
        </Points>
        <Points id="p2"><Target parameter="cut"/><RealPoint time="0" value="0.1"/></Points>
        <Points id="p3"><Target parameter="km"/><BoolPoint time="0" value="true"/></Points>
      </Lanes>
      <Lanes track="a" id="l2">
        <Clips id="c2">
          <Clip time="8" duration="4" playStart="0" name="Outer">
            <Clips id="c3">
              <Clip time="-1" duration="5" contentTimeUnit="beats" playStart="0" fadeTimeUnit="beats" fadeInTime="0.5">
                <Warps contentTimeUnit="seconds" id="w">
                  <Audio channels="2" sampleRate="44100" duration="3.097" id="au"><File path="audio/loop.wav"/></Audio>
                  <Warp time="0" contentTime="0"/>
                  <Warp time="5" contentTime="1.5"/>
                </Warps>
              </Clip>
            </Clips>
          </Clip>
        </Clips>
      </Lanes>
      <Points track="a" id="p4"><Target expression="channelController" controller="7"/><RealPoint time="0" value="1"/></Points>
    </Lanes>
    <Markers id="mk"><Marker time="0" name="Intro"/></Markers>
    <TempoAutomation unit="bpm" id="ta"><RealPoint time="0" value="100"/><RealPoint time="16" value="120"/></TempoAutomation>
  </Arrangement>
  <Scenes><Scene id="sc1"/></Scenes>
</Project>"##;

    fn song() -> Document {
        Document {
            project_xml: SONG.as_bytes().to_vec(),
            metadata_xml: Some(b"<MetaData><Title>Night &amp; Day</Title></MetaData>".to_vec()),
            media: vec![
                ("plugins/kit.vstpreset".into(), preset(CLASS, b"component")),
                ("plugins/lost.clap-preset".into(), b"clap state".to_vec()),
            ],
        }
    }

    fn catalog() -> Vec<PluginInfo> {
        vec![PluginInfo {
            id: bitdepth_plugins::PluginId::Vst3Class(
                "/VST3/Drums.vst3".into(),
                CLASS.parse().unwrap(),
            ),
            name: "Drums Pro".into(),
            vendor: "Example".into(),
            format: Format::Vst3,
            kind: bitdepth_plugins::Kind::Instrument,
        }]
    }

    #[test]
    fn a_full_project_maps_its_structure_mixer_and_plugins() {
        let m = map(&song(), None, &catalog()).unwrap();
        let s = &m.session;
        assert_eq!(m.title.as_deref(), Some("Night & Day"));
        assert_eq!(m.application, "Bitwig Studio");
        assert_eq!(
            (s.transport.tempo, s.transport.num, s.transport.den),
            (100.0, 3, 4)
        );
        assert!((s.main_db - -6.0206).abs() < 1e-3);
        let names: Vec<(&str, Kind)> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind)).collect();
        assert_eq!(
            names,
            [
                ("Drums", Kind::Group),
                ("Kit", Kind::Midi),
                ("Loop", Kind::Audio),
                ("Room Return", Kind::Return)
            ]
        );
        let (drums, kit, lp, ret) = (&s.tracks[0], &s.tracks[1], &s.tracks[2], &s.tracks[3]);
        assert_eq!(drums.color, Some(0));
        assert!((drums.volume_db - -6.0206).abs() < 1e-3);
        assert_eq!(kit.group, Some(drums.id));
        assert_eq!(ret.group, None);
        assert!(kit.mute && kit.solo && (kit.pan - -0.5).abs() < 1e-6);
        assert!((kit.sends[&ret.id] - -6.0206).abs() < 1e-3);
        assert_eq!(lp.sends[&ret.id], 0.0);
        assert_eq!(lp.volume_db, 6.0);
        assert!(
            !ret.pre,
            "one pre and one post send: a tie stays post-fader"
        );
        // Plugins: resolved by class id with the preset's component state; the CLAP is kept missing.
        assert_eq!(kit.inserts.len(), 2);
        let (drum, lost) = (&kit.inserts[0], &kit.inserts[1]);
        assert_eq!(drum.plugin, format!("/VST3/Drums.vst3#{CLASS}"));
        assert_eq!((drum.name.as_str(), drum.bypass), ("Drums Pro", true));
        assert_eq!(drum.state.as_slice(), b"component");
        assert_eq!(
            drum.values.get(&7),
            Some(&0.3),
            "listed values apply over the state"
        );
        assert_eq!(
            drum.automation,
            BTreeMap::from([(
                7,
                vec![Bp {
                    beat: 0.0,
                    value: 0.1,
                    curve: 0.0
                }]
            )]),
            "plugin automation waits on its insert by parameterID"
        );
        assert!(kit
            .automation
            .iter()
            .all(|e| !matches!(e.param, Param::Plugin { .. })));
        assert_eq!(lost.plugin, "dawproject:clap:com.example.lost");
        assert_eq!(lost.state.as_slice(), b"clap state");
        let mut ids: Vec<u32> = s
            .tracks
            .iter()
            .map(|t| t.id)
            .chain(kit.inserts.iter().map(|i| i.uid))
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 6);
        assert!(s.next > *ids.last().unwrap());
        let text = m.report.text();
        for line in [
            "The tempo changes 1 time;",
            "Return ‘Room Return’ was inside group ‘Drums’",
            "built-in device ‘EQ’",
            "CLAP plugin ‘Lost Synth’ (com.example.lost) is not installed",
            "volume 12.0 dB is above Bloom’s +6 dB",
            "Track ‘Loop’ is routed to ‘elsewhere’; in Bloom it plays to Main.",
            "1 pre-fader and 1 post-fader send",
            "clip ‘Muted’ is switched off",
            "1 note on MIDI channels other than 1",
            "mute automation",
            "Automation of channelController on track ‘Loop’",
            "is time-stretched",
            "1 arrangement marker not imported",
            "1 clip launcher scene not imported",
        ] {
            assert!(text.contains(line), "missing {line:?} in\n{text}");
        }
        assert!(!text.contains("parameter ‘Cutoff’"), "{text}");
    }

    #[test]
    fn loops_unroll_nested_clips_compose_and_hold_points_step() {
        let m = map(&song(), None, &catalog()).unwrap();
        let s = &m.session;
        let kit = &s.tracks[1];
        // A 6-beat clip looping 2 beats: three passes, each from the loop start.
        let passes: Vec<(f64, f64, f64)> = kit
            .clips
            .iter()
            .map(|c| (c.start, c.offset, c.length))
            .collect();
        assert_eq!(passes, [(4.0, 0.0, 2.0), (6.0, 0.0, 2.0), (8.0, 0.0, 2.0)]);
        let note = &kit.clips[0].notes[1];
        assert_eq!((note.key, note.velocity), (38, 0.7));
        assert_eq!(note.expression[0].kind, NoteExprKind::Pitch);
        assert_eq!(note.expression[0].points, [[0.0, 0.0], [0.5, 2.0]]);
        // Hold: the value stays to the next point, then steps.
        let e = kit.envelope(Param::Volume).unwrap();
        let v = automation::volume_norm(0.0);
        let half = automation::volume_norm(-6.0206);
        let pts: Vec<(f64, f32)> = e.points.iter().map(|p| (p.beat, p.value)).collect();
        assert_eq!(pts.len(), 3);
        assert_eq!((pts[0], pts[1]), ((0.0, v), (4.0, v)));
        assert!((pts[2].1 - half).abs() < 1e-4 && pts[2].0 == 4.0);
        // The inner clip starts a beat before the outer one shows it: it is heard from beat 8,
        // a beat into its content, through the outer clip's end at 12.
        let c = &s.tracks[2].clips[0];
        let spb = 0.6;
        assert!(close(c.start, 8.0) && close(c.length, 4.0 * spb), "{c:?}");
        assert!(
            close(c.offset, 1.5 / 5.0),
            "a beat into a 5-beat warp of 1.5 s: {c:?}"
        );
        assert!(close(c.fade_in, 0.5 * spb));
        assert_eq!(c.file, "#0");
    }

    #[test]
    fn a_vstpreset_gives_its_class_and_component_state() {
        let (class, comp) = vstpreset(&preset(CLASS, b"abc")).unwrap();
        assert_eq!(class, class_id(CLASS));
        assert_eq!(comp, b"abc");
        assert!(vstpreset(b"VST3short").is_err());
    }

    #[test]
    fn colours_take_the_nearest_palette_entry() {
        assert_eq!(palette("#ff5c5c"), Some(0));
        assert_eq!(palette("#46c8ff"), Some(7));
        assert_eq!(palette("red"), None);
    }
}
