//! Portable reader for Ableton Live's gzipped XML set format.
//!
//! This layer intentionally keeps Live's XML representation private. Version
//! differences are normalized here before project mapping.

use std::collections::BTreeMap;
use std::io::Read;

use crate::automation::{Bp, Envelope, Param, MAX_POINTS};
use crate::projects::import_report::ImportReport;
use crate::session::{Clip, Kind, Note, Session, Track};
use bitdepth_plugins::{PluginId, PluginInfo};
use quick_xml::events::Event;
use quick_xml::Reader;

pub type Report = ImportReport;

#[derive(Clone)]
pub struct Imported {
    pub session: Session,
    pub report: Report,
}

#[derive(Debug, Clone)]
pub struct LiveSet {
    pub live_version: u32,
    root: Element,
}

#[derive(Debug, Clone, Default)]
struct Element {
    name: String,
    attrs: BTreeMap<String, String>,
    text: String,
    children: Vec<Element>,
}

impl Element {
    fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    fn descendants<'a>(&'a self, name: &str) -> Vec<&'a Element> {
        let mut found = Vec::new();
        for child in &self.children {
            if child.name == name {
                found.push(child);
            }
            found.extend(child.descendants(name));
        }
        found
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.child(name)
            .and_then(|child| child.attrs.get("Value"))
            .map(String::as_str)
    }

    fn number(&self, name: &str) -> Option<f64> {
        self.attrs
            .get(name)
            .and_then(|value| value.parse().ok())
            .or_else(|| self.value(name).and_then(|value| value.parse().ok()))
            .filter(|value: &f64| value.is_finite())
    }

    fn text_or_value(&self) -> Option<&str> {
        self.attrs.get("Value").map(String::as_str).or_else(|| {
            let value = self.text.trim();
            (!value.is_empty()).then_some(value)
        })
    }
}

/// Decode an `.als` file and parse its XML without making assumptions about
/// the host platform. Both raw XML (used by fixtures) and gzip files are
/// accepted. Errors identify the input stage and, for XML, its byte offset.
pub fn read(bytes: &[u8]) -> Result<LiveSet, String> {
    let xml = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut decoder = flate2::read::GzDecoder::new(bytes);
        let mut xml = Vec::new();
        decoder
            .read_to_end(&mut xml)
            .map_err(|error| format!("invalid Ableton set gzip: {error}"))?;
        xml
    } else {
        bytes.to_vec()
    };
    let root = parse_xml(&xml)?;
    if root.name != "Ableton" {
        return Err(format!(
            "expected Ableton root element, found <{}>",
            root.name
        ));
    }
    let major = root
        .attrs
        .get("MajorVersion")
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| "Ableton set has no valid MajorVersion".to_string())?;
    if major != 5 {
        return Err(format!("unsupported Ableton XML major version {major}"));
    }
    // Live writes `11.0_433`: the release, then its schema build.
    let live_version = root
        .attrs
        .get("MinorVersion")
        .and_then(|value| value.split(['.', '_']).next()?.parse::<u32>().ok())
        .ok_or_else(|| "Ableton set has no valid MinorVersion".to_string())?;
    if !(10..=12).contains(&live_version) {
        return Err(format!(
            "unsupported Ableton Live version {live_version}; expected 10, 11, or 12"
        ));
    }
    if root.child("LiveSet").is_none() {
        return Err("Ableton set is missing <LiveSet>".into());
    }
    Ok(LiveSet { live_version, root })
}

/// Map the arrangement subset Bloom can represent into a new session.
/// Anything deliberately omitted is named in the report.
pub fn map(live: &LiveSet) -> Imported {
    map_with_catalog(live, &[])
}

/// Map with Bloom's installed plugin catalog, resolving Live's VST3 ids
/// where possible and adding unresolved devices as named placeholders.
pub fn map_with_catalog(live: &LiveSet, catalog: &[PluginInfo]) -> Imported {
    let mut session = Session::default();
    let mut report = Report { items: Vec::new() };
    let mut next_insert_uid = 1u32;
    let live_set = live.root.child("LiveSet").expect("read validated LiveSet");
    if let Some(master) = live_set.child("MasterTrack") {
        if let Some(tempo) = master
            .descendants("Tempo")
            .into_iter()
            .find_map(|tempo| tempo.child("Manual").and_then(|v| v.number("Value")))
            .filter(|tempo| tempo.is_finite() && *tempo > 0.0)
        {
            session.transport.tempo = tempo;
        }
        if let Some(signature) = master.descendants("TimeSignature").into_iter().next() {
            let num = signature
                .child("Numerator")
                .and_then(Element::text_or_value)
                .and_then(|v| v.parse().ok());
            let den = signature
                .child("Denominator")
                .and_then(Element::text_or_value)
                .and_then(|v| v.parse().ok());
            if let (Some(num), Some(den)) = (num, den) {
                session.transport.num = num;
                session.transport.den = den;
            }
        }
    }
    if live_set.descendants("Tempo").len() > 1 {
        report.add("Tempo automation and tempo changes were not imported; Bloom uses the first tempo only.");
    }
    if live_set.descendants("TimeSignature").len() > 1 {
        report.add("Time signature changes after the first meter were not imported.");
    }
    if let Some(tracks) = live_set.child("Tracks") {
        let source_tracks: Vec<_> = tracks
            .children
            .iter()
            .filter(|track| {
                matches!(
                    track.name.as_str(),
                    "AudioTrack" | "MidiTrack" | "ReturnTrack" | "GroupTrack"
                )
            })
            .collect();
        let return_tracks: Vec<u32> = source_tracks
            .iter()
            .enumerate()
            .filter_map(|(index, source)| {
                (source.name == "ReturnTrack").then_some(index as u32 + 1)
            })
            .collect();
        next_insert_uid = source_tracks.len() as u32 + 1;
        for (index, source) in source_tracks.iter().enumerate() {
            let kind = match source.name.as_str() {
                "MidiTrack" => Kind::Midi,
                "ReturnTrack" => Kind::Return,
                "GroupTrack" => Kind::Group,
                _ => Kind::Audio,
            };
            let name = source
                .child("Name")
                .and_then(|node| {
                    node.child("EffectiveName")
                        .or_else(|| node.child("UserName"))
                })
                .and_then(Element::text_or_value)
                .filter(|name| !name.is_empty())
                .unwrap_or(match kind {
                    Kind::Audio => "Audio",
                    Kind::Midi => "MIDI",
                    Kind::Return => "Return",
                    Kind::Group => "Group",
                })
                .to_string();
            let id = index as u32 + 1;
            let mut track = Track::new(id, kind, name.clone());
            let mixer = source
                .child("DeviceChain")
                .and_then(|chain| chain.child("Mixer"));
            if let Some(mixer) = mixer {
                if let Some(volume) = mixer
                    .child("Volume")
                    .and_then(|v| v.child("Manual"))
                    .and_then(|v| v.number("Value"))
                {
                    if volume > 0.0 && volume.is_finite() {
                        track.volume_db = (20.0 * volume.log10()) as f32;
                    } else if volume == 0.0 {
                        track.volume_db = -70.0;
                    }
                }
                if let Some(pan) = mixer
                    .child("Pan")
                    .and_then(|v| v.child("Manual"))
                    .and_then(|v| v.number("Value"))
                {
                    if pan.is_finite() {
                        track.pan = pan.clamp(-1.0, 1.0) as f32;
                    }
                }
            }
            track.mute = source
                .child("DeviceChain")
                .and_then(|chain| chain.child("Mixer"))
                .and_then(|mixer| mixer.child("Speaker"))
                .and_then(|speaker| speaker.child("Manual").or(Some(speaker)))
                .and_then(|speaker| speaker.number("Value"))
                == Some(0.0);
            track.solo = source
                .child("DeviceChain")
                .and_then(|chain| chain.child("Mixer"))
                .and_then(|mixer| mixer.child("Solo"))
                .and_then(|solo| solo.child("Manual").or(Some(solo)))
                .and_then(|solo| solo.number("Value"))
                .is_some_and(|value| value != 0.0);
            if let Some(color) = source
                .child("Color")
                .and_then(Element::text_or_value)
                .and_then(|v| v.parse::<u8>().ok())
            {
                track.color = Some(color);
            }
            for device in source
                .child("DeviceChain")
                .and_then(|chain| chain.child("Devices"))
                .into_iter()
                .flat_map(|devices| devices.children.iter())
            {
                track.inserts.push(map_device(
                    device,
                    catalog,
                    &name,
                    next_insert_uid,
                    &mut report,
                ));
                next_insert_uid += 1;
            }
            let unmapped_automation = map_track_automation(source, &mut track, &mut report);
            if unmapped_automation > 0 {
                report.add(format!(
                    "Track ‘{name}’: {unmapped_automation} automation envelope(s) were not imported."
                ));
            }
            map_sends(source, &mut track, &return_tracks, &mut report);
            if let Some(parent) = source
                .child("TrackGroupId")
                .and_then(Element::text_or_value)
                .and_then(|v| v.parse::<i32>().ok())
                .filter(|v| *v >= 0)
            {
                let parent = parent as usize;
                if parent < source_tracks.len() && source_tracks[parent].name == "GroupTrack" {
                    track.group = Some(parent as u32 + 1);
                } else {
                    report.add(format!(
                        "Track ‘{name}’: group parent could not be resolved."
                    ));
                }
            }
            map_clips(source, &mut track, &mut report, session.transport.tempo);
            session.tracks.push(track);
        }
    }
    if live_set.descendants("ClipSlot").iter().any(|slot| {
        slot.children
            .iter()
            .any(|child| matches!(child.name.as_str(), "AudioClip" | "MidiClip"))
    }) {
        report.add("Session View clips are not imported; only arrangement clips are mapped.");
    }
    if let Some(master) = live_set.child("MasterTrack") {
        let master_devices = master
            .child("DeviceChain")
            .and_then(|chain| chain.child("Devices"))
            .map_or(0, |devices| devices.children.len());
        if master_devices > 0 {
            report.add(format!(
                "Master track: {master_devices} device(s) and their state were not imported."
            ));
        }
        let master_automation = master.descendants("AutomationEnvelope").len();
        if master_automation > 0 {
            report.add(format!(
                "Master track: {master_automation} automation envelope(s) were not imported."
            ));
        }
    }
    session.next = next_insert_uid;
    Imported { session, report }
}

/// What a Live automation target moves: a mixer parameter, or parameter
/// `id` (the plugin's own) of the insert at `index` in the track's chain.
#[derive(Clone, Copy)]
enum Target {
    Mixer(Param),
    Plugin { index: usize, id: u32 },
}

fn map_track_automation(source: &Element, track: &mut Track, report: &mut Report) -> usize {
    let mut targets = BTreeMap::new();
    for (tag, param) in [("Volume", Param::Volume), ("Pan", Param::Pan)] {
        for control in source.descendants(tag) {
            if let Some(id) = control
                .descendants("AutomationTarget")
                .into_iter()
                .find_map(|target| target.attrs.get("Id"))
            {
                targets.insert(id.clone(), Target::Mixer(param));
            }
        }
    }
    // A plugin device's parameters, one insert per device (as map_device
    // made them); a rack's are inside its chains and stay unmapped.
    for (index, device) in source
        .child("DeviceChain")
        .and_then(|chain| chain.child("Devices"))
        .into_iter()
        .flat_map(|devices| devices.children.iter())
        .enumerate()
    {
        if device.name.ends_with("GroupDevice") || device.descendants("PluginDesc").is_empty() {
            continue;
        }
        for parameter in device
            .child("ParameterList")
            .into_iter()
            .flat_map(|list| list.children.iter())
        {
            let id = parameter
                .value("ParameterId")
                .and_then(|id| id.parse::<i64>().ok())
                .and_then(|id| u32::try_from(id).ok());
            let target = parameter
                .child("ParameterValue")
                .and_then(|value| value.child("AutomationTarget"))
                .and_then(|target| target.attrs.get("Id"));
            if let (Some(id), Some(target)) = (id, target) {
                targets.insert(target.clone(), Target::Plugin { index, id });
            }
        }
    }
    let mut unmapped = 0;
    let mut waiting = BTreeMap::<usize, usize>::new();
    for envelope in source.descendants("AutomationEnvelope") {
        let target = envelope
            .descendants("PointeeId")
            .into_iter()
            .find_map(Element::text_or_value)
            .and_then(|id| targets.get(id).copied());
        let param = match target {
            Some(Target::Mixer(param)) => param,
            // Live writes a plugin parameter's envelope normalized 0…1.
            Some(Target::Plugin { index, id }) if index < track.inserts.len() => {
                let points = plugin_points(envelope);
                if points.is_empty() {
                    unmapped += 1;
                    continue;
                }
                track.inserts[index].automation.insert(id, points);
                *waiting.entry(index).or_default() += 1;
                if curved(envelope) {
                    report.add(format!(
                        "Track ‘{}’: automation curve shape was flattened to straight segments.",
                        track.name
                    ));
                }
                continue;
            }
            _ => {
                unmapped += 1;
                continue;
            }
        };
        let points: Vec<_> = envelope
            .descendants("FloatEvent")
            .into_iter()
            .filter_map(|event| {
                let beat = event.attrs.get("Time")?.parse::<f64>().ok()?;
                let value = event.attrs.get("Value")?.parse::<f64>().ok()?;
                if !beat.is_finite() || !value.is_finite() {
                    return None;
                }
                let normalized = match param {
                    Param::Volume => {
                        if value <= 0.0 {
                            0.0
                        } else {
                            crate::automation::volume_norm((20.0 * value.log10()) as f32)
                        }
                    }
                    Param::Pan => crate::automation::pan_norm(value as f32),
                    _ => value as f32,
                };
                Some(Bp {
                    beat,
                    value: normalized.clamp(0.0, 1.0),
                    curve: 0.0,
                })
            })
            .collect();
        if points.is_empty() {
            unmapped += 1;
            continue;
        }
        track.automation.push(Envelope {
            param,
            points,
            enabled: true,
        });
        if curved(envelope) {
            report.add(format!(
                "Track ‘{}’: automation curve shape was flattened to straight segments.",
                track.name
            ));
        }
    }
    for (index, n) in waiting {
        let ins = &track.inserts[index];
        if ins.plugin.starts_with("als:") {
            report.add(format!(
                "Track ‘{}’: {n} automation envelope(s) of ‘{}’ wait for the plugin; they play once it is installed and the project reopens.",
                track.name, ins.name
            ));
        }
    }
    if track
        .inserts
        .iter()
        .flat_map(|i| i.automation.values())
        .any(|points| points.len() > MAX_POINTS)
    {
        report.add(format!(
            "Track ‘{}’: plugin automation with more than {MAX_POINTS} points keeps the first {MAX_POINTS}.",
            track.name
        ));
        for ins in &mut track.inserts {
            for points in ins.automation.values_mut() {
                points.truncate(MAX_POINTS);
            }
        }
    }
    unmapped
}

fn curved(envelope: &Element) -> bool {
    envelope
        .descendants("FloatEvent")
        .iter()
        .any(|event| event.attrs.contains_key("Curve"))
}

/// A plugin parameter's envelope: Live's values are already 0…1.
fn plugin_points(envelope: &Element) -> Vec<Bp> {
    let mut points: Vec<Bp> = envelope
        .descendants("FloatEvent")
        .into_iter()
        .filter_map(|event| {
            let beat = event.attrs.get("Time")?.parse::<f64>().ok()?;
            let value = event.attrs.get("Value")?.parse::<f64>().ok()?;
            (beat.is_finite() && value.is_finite()).then(|| Bp {
                beat: beat.max(0.0),
                value: value.clamp(0.0, 1.0) as f32,
                curve: 0.0,
            })
        })
        .collect();
    points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    points
}

fn map_sends(source: &Element, track: &mut Track, returns: &[u32], report: &mut Report) {
    for holder in source.descendants("TrackSendHolder") {
        let index = holder
            .attrs
            .get("Id")
            .and_then(|value| value.parse::<usize>().ok())
            .or_else(|| {
                holder
                    .child("Id")
                    .and_then(Element::text_or_value)
                    .and_then(|value| value.parse().ok())
            });
        let value = holder
            .child("Send")
            .and_then(|send| send.child("Manual"))
            .and_then(|manual| manual.number("Value"));
        let Some((Some(return_id), Some(value))) =
            index.map(|index| (returns.get(index).copied(), value))
        else {
            report.add(format!(
                "Track ‘{}’: a send target or level could not be resolved.",
                track.name
            ));
            continue;
        };
        if value > 0.0 {
            track.sends.insert(return_id, (20.0 * value.log10()) as f32);
        }
    }
}

/// One Live device as an insert: a plugin by its id with the state Live
/// saved for it, a native device as its nearest Bitdepth match, anything
/// else a named placeholder that loads as not installed. What does not
/// carry over is reported.
fn map_device(
    device: &Element,
    catalog: &[PluginInfo],
    track_name: &str,
    uid: u32,
    report: &mut Report,
) -> crate::session::Insert {
    let device_name = live_device_name(device).unwrap_or_else(|| device.name.clone());
    let bypass = device
        .child("On")
        .and_then(|on| on.value("Manual"))
        .is_some_and(|on| on == "false");
    let placeholder = |name: &str| {
        (
            format!("als:{name}"),
            name.to_string(),
            "Ableton Live".to_string(),
        )
    };
    let mut state = Vec::new();
    let mut values = BTreeMap::new();
    let (plugin, name, vendor) = if device.name.ends_with("GroupDevice") {
        // A rack's chains have no Bloom equivalent; looking inside would
        // take a nested plugin's id for the rack.
        let inner = device
            .descendants("Devices")
            .iter()
            .map(|devices| devices.children.len())
            .sum::<usize>();
        report.add(format!(
            "Track ‘{track_name}’: rack ‘{device_name}’ and the {inner} device(s) in it were not imported (Bloom has no racks); a placeholder stands in its place."
        ));
        placeholder(&device_name)
    } else if let Some(info) = device.descendants("PluginDesc").into_iter().next() {
        let vst3 = info.child("Vst3PluginInfo");
        let au = info.child("AuPluginInfo");
        let found = live_plugin_id(device, catalog);
        let label = if vst3.is_some() {
            "VST3"
        } else if au.is_some() {
            "AU"
        } else {
            "VST2"
        };
        let preset = vst3.or(au).and_then(|info| {
            info.child("Preset")?
                .children
                .iter()
                .find(|preset| matches!(preset.name.as_str(), "Vst3Preset" | "AuPreset"))
        });
        // What Bloom stores for an insert: a VST3's component state, an AU's ClassInfo.
        let blob = preset.and_then(|preset| {
            preset
                .child("ProcessorState")
                .or_else(|| preset.child("Buffer"))
        });
        match blob.map(|blob| hex_bytes(&blob.text)) {
            Some(Some(bytes)) => state = bytes,
            Some(None) => report.add(format!(
                "Track ‘{track_name}’: {label} plugin ‘{device_name}’’s saved state could not be read; it starts from its defaults."
            )),
            None => {}
        }
        if preset
            .and_then(|preset| preset.child("ControllerState"))
            .and_then(|controller| hex_bytes(&controller.text))
            .is_some_and(|bytes| !bytes.is_empty())
        {
            report.add(format!(
                "Track ‘{track_name}’: {label} plugin ‘{device_name}’’s editor state (its VST3 controller state) was not imported; its sound state was."
            ));
        }
        for parameter in device
            .child("ParameterList")
            .into_iter()
            .flat_map(|list| list.children.iter())
        {
            let id = parameter
                .value("ParameterId")
                .and_then(|id| id.parse::<i64>().ok())
                .and_then(|id| u32::try_from(id).ok());
            let value = parameter
                .child("ParameterValue")
                .and_then(|value| value.number("Manual"));
            if let (Some(id), Some(value)) = (id, value) {
                values.insert(id, value.clamp(0.0, 1.0));
            }
        }
        // The plugin's own state is authoritative; Live's parameter list
        // mirrors it, so it only stands in when there is no state.
        if !state.is_empty() {
            values.clear();
        } else if values.is_empty() && label != "VST2" {
            report.add(format!(
                "Track ‘{track_name}’: {label} plugin ‘{device_name}’ has no saved state or parameter values; it starts from its defaults."
            ));
        }
        match found {
            Some(info) => (info.id.to_string(), info.name.clone(), info.vendor.clone()),
            None => {
                report.add(if label == "VST2" {
                    format!("Track ‘{track_name}’: VST2 plugin ‘{device_name}’ was not imported (Bloom hosts VST3, CLAP and AU); a placeholder stands in its place.")
                } else {
                    format!("Track ‘{track_name}’: {label} plugin ‘{device_name}’ is not installed here; its insert and state are kept as not installed.")
                });
                placeholder(&device_name)
            }
        }
    } else if let Some(info) =
        native_device_target(&device_name).and_then(|target| find_plugin(catalog, target))
    {
        report.add(format!(
            "Track ‘{track_name}’: Live’s ‘{device_name}’ became {}; its settings were not carried over.",
            info.name
        ));
        (info.id.to_string(), info.name.clone(), info.vendor.clone())
    } else {
        report.add(format!(
            "Track ‘{track_name}’: Live’s ‘{device_name}’ has no Bloom equivalent installed; a placeholder stands in its place."
        ));
        placeholder(&device_name)
    };
    crate::session::Insert {
        uid,
        stereo_outputs: 1,
        plugin,
        name,
        vendor,
        bypass,
        state: state.into(),
        values,
        automation: Default::default(),
        mpe_bend: crate::session::MPE_BEND,
    }
}

/// Live writes binary state as hex, wrapped across lines.
fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if digits.len() % 2 != 0 {
        return None;
    }
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn live_device_name(device: &Element) -> Option<String> {
    let user = device
        .value("UserName")
        .filter(|name| !name.trim().is_empty());
    let plugin = || {
        let info = device.descendants("PluginDesc").into_iter().next()?;
        ["PlugName", "Name"].into_iter().find_map(|tag| {
            info.descendants(tag)
                .into_iter()
                .filter_map(Element::text_or_value)
                .find(|name| !name.trim().is_empty())
        })
    };
    user.or_else(plugin)
        .map(str::to_string)
        .or_else(|| native_device_name(&device.name).map(str::to_string))
        .or_else(|| {
            // Generated fixtures name a device directly.
            ["DeviceName", "OriginalName", "EffectiveName", "Name"]
                .into_iter()
                .find_map(|tag| device.value(tag))
                .filter(|name| !name.trim().is_empty())
                .map(str::to_string)
        })
}

/// The name Live shows for a native device's XML element.
fn native_device_name(element: &str) -> Option<&'static str> {
    Some(match element {
        "StereoGain" => "Utility",
        "Eq8" => "EQ Eight",
        "FilterEQ3" => "EQ Three",
        "Compressor2" => "Compressor",
        "GlueCompressor" => "Glue Compressor",
        "MultibandDynamics" => "Multiband Dynamics",
        "Echo" => "Echo",
        "Delay" => "Delay",
        "Reverb" => "Reverb",
        "Hybrid" => "Hybrid Reverb",
        "Saturator" => "Saturator",
        "Overdrive" => "Overdrive",
        "Pedal" => "Pedal",
        "AutoPan" => "Auto Pan",
        _ => return None,
    })
}

fn native_device_target(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "utility" => Some("Meridian"),
        "multiband dynamics" => Some("Multiband Comp"),
        "echo" => Some("Ribbon"),
        "delay" => Some("Eddy"),
        "reverb" | "hybrid reverb" => Some("Vault"),
        "saturator" => Some("Forge"),
        "overdrive" | "pedal" => Some("Strata"),
        "auto pan" | "tremolo" => Some("Shiver"),
        _ => None,
    }
}

fn find_plugin<'a>(catalog: &'a [PluginInfo], target: &str) -> Option<&'a PluginInfo> {
    catalog
        .iter()
        .find(|info| info.is_bitdepth() && info.name.eq_ignore_ascii_case(target))
}

fn live_plugin_id<'a>(device: &Element, catalog: &'a [PluginInfo]) -> Option<&'a PluginInfo> {
    let class = device
        .descendants("Uid")
        .into_iter()
        .find_map(live_class_id);
    class
        .and_then(|class| {
            catalog
                .iter()
                .find(|info| bitdepth_plugins::vst3_class(&info.id).is_some_and(|c| c.0 == class))
        })
        .or_else(|| {
            let code = |names: [&str; 2]| {
                names.into_iter().find_map(|name| {
                    let node = device.descendants(name).into_iter().next()?;
                    let text = node.text_or_value()?;
                    // Live writes a four-character code as its 32-bit number.
                    Some(match text.parse::<u32>() {
                        Ok(code) => String::from_utf8_lossy(&code.to_be_bytes()).into_owned(),
                        Err(_) => text.to_string(),
                    })
                })
            };
            let codes = [
                code(["ComponentType", "Type"])?,
                code(["ComponentSubType", "Subtype"])?,
                code(["ComponentManufacturer", "Manufacturer"])?,
            ];
            catalog
                .iter()
                .find(|info| matches!(&info.id, PluginId::AudioUnit(found) if found == &codes))
        })
}

/// A VST3 class id from Live's `Uid`: four signed 32-bit `Fields`, each
/// four bytes of the id, most significant first (or hex text in generated
/// fixtures).
fn live_class_id(uid: &Element) -> Option<[u8; 16]> {
    let fields: Option<Vec<i32>> = (0..4)
        .map(|i| {
            uid.value(&format!("Fields.{i}"))?
                .parse::<i64>()
                .ok()
                .map(|v| v as i32)
        })
        .collect();
    if let Some(fields) = fields {
        let mut class = [0u8; 16];
        for (i, field) in fields.iter().enumerate() {
            class[4 * i..4 * i + 4].copy_from_slice(&field.to_be_bytes());
        }
        return Some(class);
    }
    let text = uid.text_or_value()?.trim();
    text.parse::<bitdepth_plugins::ClassId>()
        .ok()
        .map(|class| class.0)
}

/// Import into a new project folder and write a human-readable report.
/// Existing project folders are never reused or overwritten.
pub fn write_project(
    live: &LiveSet,
    source_set: &std::path::Path,
    projects_root: &std::path::Path,
) -> Result<(std::path::PathBuf, Imported), String> {
    write_project_with_catalog(live, source_set, projects_root, &[])
}

pub fn write_project_with_catalog(
    live: &LiveSet,
    source_set: &std::path::Path,
    projects_root: &std::path::Path,
    catalog: &[PluginInfo],
) -> Result<(std::path::PathBuf, Imported), String> {
    let mut imported = map_with_catalog(live, catalog);
    std::fs::create_dir_all(projects_root)
        .map_err(|error| format!("could not create {}: {error}", projects_root.display()))?;
    let base_name = live
        .root
        .child("LiveSet")
        .and_then(|set| set.child("Name"))
        .and_then(Element::text_or_value)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| {
            source_set
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("Live Set")
        });
    let project_name = format!("{} (from Live)", safe_name(base_name));
    let (destination, staging) = (1..)
        .map(|n| {
            let name = if n == 1 {
                project_name.clone()
            } else {
                format!("{project_name} {n}")
            };
            let destination = projects_root.join(name);
            let staging = projects_root.join(format!(
                ".{}.importing",
                destination
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ));
            (destination, staging)
        })
        .find(|(destination, staging)| !destination.exists() && !staging.exists())
        .ok_or_else(|| "could not choose a new project folder".to_string())?;

    let result = (|| {
        std::fs::create_dir(&staging)
            .map_err(|error| format!("could not create {}: {error}", staging.display()))?;
        let media_dir = staging.join("Samples/Imported");
        for track in &mut imported.session.tracks {
            let track_name = track.name.clone();
            for clip in &mut track.clips {
                if clip.file.is_empty() {
                    continue;
                }
                let source_media = std::path::Path::new(&clip.file);
                let parent = source_set
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."));
                let candidates = if source_media.is_absolute() {
                    vec![source_media.to_path_buf()]
                } else {
                    vec![
                        parent.join(source_media),
                        parent
                            .join("Samples/Processed")
                            .join(source_media.file_name().unwrap_or_default()),
                    ]
                };
                let Some(source_media) =
                    candidates.into_iter().find(|candidate| candidate.is_file())
                else {
                    imported.report.add(format!("Track ‘{}’, clip ‘{}’: source audio ‘{}’ was not found; relink it in Bloom.", track_name, clip.name, clip.file));
                    clip.file = format!(
                        "Samples/Imported/{}",
                        std::path::Path::new(&clip.file)
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                    );
                    continue;
                };
                std::fs::create_dir_all(&media_dir).map_err(|error| {
                    format!("could not create {}: {error}", media_dir.display())
                })?;
                let file_name = source_media
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let destination_media = free_media_name(&media_dir, &file_name);
                std::fs::copy(&source_media, &destination_media).map_err(|error| {
                    format!("could not import {}: {error}", source_media.display())
                })?;
                clip.file = format!(
                    "Samples/Imported/{}",
                    destination_media
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                );
            }
        }
        imported.session.next = imported.session.next.max(
            imported
                .session
                .tracks
                .iter()
                .map(|track| track.id)
                .max()
                .unwrap_or(0)
                + 1,
        );
        imported.session.next_clip = imported
            .session
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .map(|clip| clip.id)
            .max()
            .unwrap_or(0)
            + 1;
        crate::projects::write(&staging, &imported.session)?;
        std::fs::write(staging.join("Import report.txt"), imported.report.text())
            .map_err(|error| format!("could not write import report: {error}"))?;
        std::fs::rename(&staging, &destination).map_err(|error| {
            format!(
                "could not finish new project {}: {error}",
                destination.display()
            )
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map(|()| (destination, imported))
}

fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim().trim_matches('.');
    if name.is_empty() {
        "Live Set".into()
    } else {
        name.to_string()
    }
}

fn free_media_name(dir: &std::path::Path, original: &str) -> std::path::PathBuf {
    let original = std::path::Path::new(original);
    let stem = original.file_stem().unwrap_or_default().to_string_lossy();
    let ext = original
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| {
            dir.join(if n == 1 {
                format!("{stem}{ext}")
            } else {
                format!("{stem} {n}{ext}")
            })
        })
        .find(|path| !path.exists())
        .expect("a media filename is available")
}

fn map_clips(source: &Element, track: &mut Track, report: &mut Report, tempo: f64) {
    let Some(events) = source.descendants("ArrangerAutomation").into_iter().next() else {
        return;
    };
    let clip_nodes: Vec<_> = events
        .descendants("AudioClip")
        .into_iter()
        .chain(events.descendants("MidiClip"))
        .collect();
    for (index, source_clip) in clip_nodes.iter().enumerate() {
        let name = source_clip
            .child("Name")
            .and_then(Element::text_or_value)
            .filter(|s| !s.is_empty())
            .unwrap_or("Clip")
            .to_string();
        let start = source_clip
            .child("CurrentStart")
            .and_then(Element::text_or_value)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        let end = source_clip
            .child("CurrentEnd")
            .and_then(Element::text_or_value)
            .and_then(|v| v.parse::<f64>().ok());
        let Some(end) = end.filter(|end| end.is_finite() && *end >= start) else {
            report.add(format!(
                "Track ‘{}’, clip ‘{name}’: clip length was invalid and the clip was skipped.",
                track.name
            ));
            continue;
        };
        let is_midi = source_clip.name == "MidiClip";
        let seconds_per_beat = 60.0 / tempo.max(1.0);
        let offset = source_clip
            .child("Loop")
            .and_then(|loop_| loop_.child("StartRelative"))
            .and_then(Element::text_or_value)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        let clip_gain = source_clip
            .child("SampleVolume")
            .and_then(|value| value.number("Value"))
            .or_else(|| {
                source_clip
                    .child("Volume")
                    .and_then(|value| value.child("Manual"))
                    .and_then(|value| value.number("Value"))
            });
        let mut clip = Clip {
            id: index as u32 + 1,
            name: name.clone(),
            file: String::new(),
            start,
            offset: if is_midi {
                offset
            } else {
                offset * seconds_per_beat
            },
            length: if is_midi {
                end - start
            } else {
                (end - start) * seconds_per_beat
            },
            gain_db: clip_gain.map_or(0.0, |gain| {
                if gain <= 0.0 {
                    -70.0
                } else {
                    (20.0 * gain.log10()) as f32
                }
            }),
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: source_clip
                .child("PitchCoarse")
                .and_then(Element::text_or_value)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            detune: source_clip
                .child("PitchFine")
                .and_then(Element::text_or_value)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        };
        if is_midi {
            // Live keeps a note's pitch on its KeyTrack (`MidiKey`), not on the event.
            let key_tracks = source_clip.descendants("KeyTrack");
            let events: Vec<(&Element, Option<u8>)> = if key_tracks.is_empty() {
                source_clip
                    .descendants("MidiNoteEvent")
                    .into_iter()
                    .map(|event| (event, None))
                    .collect()
            } else {
                key_tracks
                    .into_iter()
                    .flat_map(|key_track| {
                        let key = key_track
                            .child("MidiKey")
                            .and_then(Element::text_or_value)
                            .and_then(|v| v.parse().ok());
                        key_track
                            .descendants("MidiNoteEvent")
                            .into_iter()
                            .map(move |event| (event, key))
                    })
                    .collect()
            };
            let notes: Vec<_> = events
                .into_iter()
                .map(|(event, track_key)| Note {
                    beat: event
                        .attrs
                        .get("Time")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0.0),
                    len: event
                        .attrs
                        .get("Duration")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0.0),
                    key: event
                        .attrs
                        .get("Key")
                        .and_then(|v| v.parse().ok())
                        .or(track_key)
                        .unwrap_or(60),
                    velocity: event
                        .attrs
                        .get("Velocity")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(100.0)
                        / 127.0,
                    ..Note::default()
                })
                .collect();
            clip.notes = notes.into();
        } else {
            let media = source_clip
                .descendants("RelativePath")
                .into_iter()
                .find_map(|path| {
                    path.attrs.get("Value").cloned().or_else(|| {
                        (!path.text.trim().is_empty()).then(|| path.text.trim().to_string())
                    })
                });
            if let Some(media) = media.filter(|path| !path.is_empty() && path != ".") {
                clip.file = media;
            } else {
                report.add(format!("Track ‘{}’, clip ‘{name}’: source audio is missing or embedded; relink it after import.", track.name));
            }
            if source_clip
                .child("Warping")
                .and_then(|warping| warping.child("Value"))
                .and_then(Element::text_or_value)
                .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
                || source_clip
                    .descendants("WarpMarker")
                    .into_iter()
                    .next()
                    .is_some()
            {
                report.add(format!("Track ‘{}’, clip ‘{name}’: warped audio was placed un-warped at its original timing.", track.name));
            }
        }
        if let (false, Some(fades)) = (is_midi, source_clip.child("Fades")) {
            // Live's fade lengths are beats; an audio clip's are seconds.
            let beats = |field: &str| {
                fades
                    .child(field)
                    .and_then(Element::text_or_value)
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map_or(0.0, |v| v * seconds_per_beat)
            };
            let (fade_in, fade_out) = (beats("FadeInLength"), beats("FadeOutLength"));
            // Fades longer than the clip share it in proportion.
            let scale = if fade_in + fade_out > clip.length && clip.length > 0.0 {
                clip.length / (fade_in + fade_out)
            } else {
                1.0
            };
            clip.fade_in = fade_in * scale;
            clip.fade_out = fade_out * scale;
            for (which, length, curve) in [
                ("fade in", fade_in, ["FadeInCurveSkew", "FadeInCurveSlope"]),
                (
                    "fade out",
                    fade_out,
                    ["FadeOutCurveSkew", "FadeOutCurveSlope"],
                ),
            ] {
                let curved = curve.iter().any(|field| {
                    fades
                        .child(field)
                        .and_then(Element::text_or_value)
                        .and_then(|v| v.parse::<f64>().ok())
                        .is_some_and(|v| v != 0.0)
                });
                if length > 0.0 && curved {
                    report.add(format!(
                        "Track ‘{}’, clip ‘{name}’: its {which}’s curve was made straight (Bloom’s fades are linear).",
                        track.name
                    ));
                }
            }
        }
        if source_clip.child("Gain").is_some() && clip_gain.is_none() {
            report.add(format!(
                "Track ‘{}’, clip ‘{name}’: clip gain uses an unsupported field and was not imported.",
                track.name
            ));
        }
        if is_midi && !source_clip.descendants("NoteExpressionEvent").is_empty() {
            report.add(format!(
                "Track ‘{}’, clip ‘{name}’: per-note expression was not imported.",
                track.name
            ));
        }
        track.clips.push(clip);
    }
}

fn parse_xml(xml: &[u8]) -> Result<Element, String> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text(true);
    let mut buffer = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut root = None;
    loop {
        let event = reader.read_event_into(&mut buffer).map_err(|error| {
            format!(
                "invalid Ableton XML at byte {}: {error}",
                reader.buffer_position()
            )
        })?;
        match event {
            Event::Start(start) => {
                let mut element = Element {
                    name: String::from_utf8_lossy(start.local_name().as_ref()).into_owned(),
                    ..Element::default()
                };
                for attr in start.attributes() {
                    let attr = attr.map_err(|error| format!("invalid XML attribute: {error}"))?;
                    let name = String::from_utf8_lossy(attr.key.local_name().as_ref()).into_owned();
                    let value = attr
                        .decode_and_unescape_value(reader.decoder())
                        .map_err(|error| format!("invalid XML attribute value: {error}"))?
                        .into_owned();
                    element.attrs.insert(name, value);
                }
                stack.push(element);
            }
            Event::Empty(empty) => {
                let mut element = Element {
                    name: String::from_utf8_lossy(empty.local_name().as_ref()).into_owned(),
                    ..Element::default()
                };
                for attr in empty.attributes() {
                    let attr = attr.map_err(|error| format!("invalid XML attribute: {error}"))?;
                    let name = String::from_utf8_lossy(attr.key.local_name().as_ref()).into_owned();
                    let value = attr
                        .decode_and_unescape_value(reader.decoder())
                        .map_err(|error| format!("invalid XML attribute value: {error}"))?
                        .into_owned();
                    element.attrs.insert(name, value);
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(element);
                } else if root.replace(element).is_some() {
                    return Err("Ableton XML has multiple root elements".into());
                }
            }
            Event::Text(text) => {
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(
                        &text
                            .xml_content()
                            .map_err(|error| format!("invalid XML text: {error}"))?,
                    );
                }
            }
            Event::CData(text) => {
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(
                        &text
                            .decode()
                            .map_err(|error| format!("invalid XML CDATA: {error}"))?,
                    );
                }
            }
            Event::GeneralRef(reference) => {
                if let Some(element) = stack.last_mut() {
                    element.text.push_str(
                        &reference
                            .decode()
                            .map_err(|error| format!("invalid XML reference: {error}"))?,
                    );
                }
            }
            Event::End(_) => {
                let element = stack
                    .pop()
                    .ok_or_else(|| "unexpected XML closing tag".to_string())?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(element);
                } else if root.replace(element).is_some() {
                    return Err("Ableton XML has multiple root elements".into());
                }
            }
            Event::Eof => break,
            Event::DocType(_) | Event::Decl(_) | Event::PI(_) | Event::Comment(_) => {}
        }
        buffer.clear();
    }
    if !stack.is_empty() {
        return Err("unexpected end of Ableton XML".into());
    }
    root.ok_or_else(|| "empty Ableton XML".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_live_set_and_reports_its_version() {
        let xml = br#"<?xml version="1.0"?><Ableton MajorVersion="5" MinorVersion="12"><LiveSet><Tracks/></LiveSet></Ableton>"#;
        let parsed = read(xml).unwrap();
        assert_eq!(parsed.live_version, 12);
    }

    #[test]
    fn refuses_unsupported_major_versions_and_missing_live_set() {
        let major = br#"<Ableton MajorVersion="6" MinorVersion="12"><LiveSet/></Ableton>"#;
        assert!(read(major).unwrap_err().contains("major version 6"));
        let missing = br#"<Ableton MajorVersion="5" MinorVersion="12"/>"#;
        assert!(read(missing).unwrap_err().contains("missing <LiveSet>"));
    }

    #[test]
    fn reads_gzipped_generated_fixtures_for_live_10_through_12() {
        let fixtures: [(&[u8], u32); 3] = [
            (include_bytes!("fixtures/live10.als"), 10),
            (include_bytes!("fixtures/live11.als"), 11),
            (include_bytes!("fixtures/live12.als"), 12),
        ];
        let expected: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/expected.json")).unwrap();
        for (fixture, version) in fixtures {
            let live = read(fixture).unwrap();
            assert_eq!(live.live_version, version);
            let imported = map(&live);
            let actual = serde_json::json!({
                "tempo": imported.session.transport.tempo,
                "tracks": imported.session.tracks.iter().map(|track| serde_json::json!({
                    "name": track.name,
                    "kind": format!("{:?}", track.kind),
                    "group": track.group,
                    "clips": track.clips.iter().map(|clip| if clip.is_midi() {
                        serde_json::json!({ "name": clip.name, "start": clip.start, "length": clip.length,
                            "notes": clip.notes.iter().map(|note| serde_json::json!({"beat": note.beat, "len": note.len, "key": note.key})).collect::<Vec<_>>() })
                    } else {
                        serde_json::json!({ "name": clip.name, "start": clip.start, "length": clip.length, "file": clip.file })
                    }).collect::<Vec<_>>()
                })).collect::<Vec<_>>()
            });
            assert_eq!(actual, expected, "Live {version} fixture mapping");
        }
    }

    #[test]
    fn maps_tracks_mixer_settings_and_midi_notes_and_reports_unmapped_session_clips() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="12"><LiveSet>
            <MasterTrack><DeviceChain><Mixer><Tempo><Manual Value="128"/></Tempo></Mixer></DeviceChain></MasterTrack>
            <Tracks>
              <MidiTrack><Name><EffectiveName Value="Keys"/></Name><DeviceChain><Mixer><Volume><Manual Value="0.5"/></Volume><Pan><Manual Value="0.25"/></Pan></Mixer></DeviceChain>
                <ArrangerAutomation><Events><MidiClip><Name Value="Phrase"/><CurrentStart Value="2"/><CurrentEnd Value="6"/><Notes><KeyTracks><KeyTrack><Notes><MidiNoteEvent Time="0" Duration="1.5" Key="60" Velocity="100"/></Notes></KeyTrack></KeyTracks></Notes></MidiClip></Events></ArrangerAutomation>
              </MidiTrack>
            </Tracks><Scenes><Scene><ClipSlot><MidiClip/></ClipSlot></Scene></Scenes></LiveSet></Ableton>"#;
        let imported = map(&read(xml).unwrap());
        assert_eq!(imported.session.transport.tempo, 128.0);
        assert_eq!(imported.session.tracks[0].name, "Keys");
        assert!((imported.session.tracks[0].volume_db - 20.0 * 0.5f32.log10()).abs() < 0.001);
        assert_eq!(imported.session.tracks[0].pan, 0.25);
        let clip = &imported.session.tracks[0].clips[0];
        assert_eq!((clip.start, clip.length), (2.0, 4.0));
        assert_eq!(clip.notes[0].key, 60);
        assert!((clip.notes[0].velocity - 100.0 / 127.0).abs() < 0.001);
        assert!(imported
            .report
            .items
            .iter()
            .any(|item| item.contains("Session View clips")));
    }

    #[test]
    fn writes_a_new_project_and_copies_audio_without_replacing_an_existing_folder() {
        let root = crate::projects::scratch("als-write");
        let set = root.join("Demo.als");
        std::fs::write(root.join("kick.wav"), b"RIFFfixture").unwrap();
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="10"><LiveSet><Name Value="Demo"/><Tracks>
            <AudioTrack><Name><EffectiveName Value="Drums"/></Name><ArrangerAutomation><Events><AudioClip><Name Value="kick"/><CurrentStart Value="0"/><CurrentEnd Value="1"/><SampleRef><FileRef><RelativePath Value="kick.wav"/></FileRef></SampleRef></AudioClip></Events></ArrangerAutomation></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let live = read(xml).unwrap();
        let projects = root.join("Projects");
        std::fs::create_dir_all(projects.join("Demo (from Live)")).unwrap();
        let (project, imported) = write_project(&live, &set, &projects).unwrap();
        assert_eq!(project.file_name().unwrap(), "Demo (from Live) 2");
        assert_eq!(
            std::fs::read(project.join("Samples/Imported/kick.wav")).unwrap(),
            b"RIFFfixture"
        );
        assert_eq!(
            imported.session.tracks[0].clips[0].file,
            "Samples/Imported/kick.wav"
        );
        assert!(project.join("Import report.txt").is_file());
        assert!(projects.join("Demo (from Live)").is_dir());
    }

    #[test]
    fn maps_static_audio_clip_gain_to_db() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="12"><LiveSet><Tracks>
            <AudioTrack><Name><EffectiveName Value="Audio"/></Name><ArrangerAutomation><Events><AudioClip><Name Value="Take"/><CurrentStart Value="0"/><CurrentEnd Value="1"/><SampleVolume Value="0.5"/><SampleRef><FileRef><RelativePath Value="take.wav"/></FileRef></SampleRef></AudioClip></Events></ArrangerAutomation></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map(&read(xml).unwrap());
        let gain_db = imported.session.tracks[0].clips[0].gain_db;
        assert!((gain_db - 20.0 * 0.5f32.log10()).abs() < 0.001);
    }

    #[test]
    fn maps_audio_clip_fades_from_beats_to_seconds() {
        // At 120 BPM a beat is 0.5 s: a 0.25-beat fade in, a 1-beat fade out.
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="11.0_433"><LiveSet><MasterTrack><DeviceChain><Mixer><Tempo><Manual Value="120"/></Tempo></Mixer></DeviceChain></MasterTrack><Tracks>
            <AudioTrack><Name><EffectiveName Value="Audio"/></Name><ArrangerAutomation><Events>
              <AudioClip><Name Value="Take"/><CurrentStart Value="0"/><CurrentEnd Value="4"/>
                <Fades><FadeInLength Value="0.25"/><FadeOutLength Value="1"/><FadeInCurveSkew Value="0"/><FadeInCurveSlope Value="0"/><FadeOutCurveSkew Value="0"/><FadeOutCurveSlope Value="0.5"/></Fades>
                <SampleRef><FileRef><RelativePath Value="take.wav"/></FileRef></SampleRef></AudioClip>
              <AudioClip><Name Value="Short"/><CurrentStart Value="4"/><CurrentEnd Value="5"/>
                <Fades><FadeInLength Value="1"/><FadeOutLength Value="1"/></Fades>
                <SampleRef><FileRef><RelativePath Value="take.wav"/></FileRef></SampleRef></AudioClip>
            </Events></ArrangerAutomation></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map(&read(xml).unwrap());
        assert_eq!(imported.session.transport.tempo, 120.0);
        let clips = &imported.session.tracks[0].clips;
        assert_eq!((clips[0].fade_in, clips[0].fade_out), (0.125, 0.5));
        assert_eq!(
            (clips[1].fade_in, clips[1].fade_out),
            (0.25, 0.25),
            "fades longer than the clip share it"
        );
        let report = imported.report.items.join("\n");
        assert!(
            report.contains("Track ‘Audio’, clip ‘Take’: its fade out’s curve was made straight (Bloom’s fades are linear)."),
            "{report}"
        );
        assert!(!report.contains("clip ‘Short’"), "{report}");
    }

    #[test]
    fn maps_track_volume_and_pan_automation_envelopes() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="12"><LiveSet><Tracks>
            <AudioTrack><Name><EffectiveName Value="Audio"/></Name><DeviceChain><Mixer>
              <Volume><Manual Value="0.5"/><AutomationTarget Id="10"/></Volume>
              <Pan><Manual Value="0"/><AutomationTarget Id="11"/></Pan>
            </Mixer></DeviceChain><AutomationEnvelopes>
              <AutomationEnvelope><EnvelopeTarget><PointeeId Value="10"/></EnvelopeTarget><Automation><Events><FloatEvent Time="0" Value="0.5"/></Events></Automation></AutomationEnvelope>
              <AutomationEnvelope><EnvelopeTarget><PointeeId Value="11"/></EnvelopeTarget><Automation><Events><FloatEvent Time="4" Value="-0.5"/></Events></Automation></AutomationEnvelope>
            </AutomationEnvelopes></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map(&read(xml).unwrap());
        let track = &imported.session.tracks[0];
        assert_eq!(track.automation.len(), 2);
        assert_eq!(track.automation[0].param, Param::Volume);
        assert!(
            (track.automation[0].points[0].value - crate::automation::volume_norm(-6.0206)).abs()
                < 0.001
        );
        assert_eq!(track.automation[1].param, Param::Pan);
        assert!((track.automation[1].points[0].value - 0.25).abs() < 0.001);
    }

    #[test]
    fn maps_sends_to_return_tracks() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="12"><LiveSet><Tracks>
            <ReturnTrack><Name><EffectiveName Value="A Reverb"/></Name></ReturnTrack>
            <AudioTrack><Name><EffectiveName Value="Vox"/></Name><DeviceChain><Mixer><Sends><TrackSendHolder Id="0"><Send><Manual Value="0.5"/></Send></TrackSendHolder></Sends></Mixer></DeviceChain></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map(&read(xml).unwrap());
        assert!((imported.session.tracks[1].sends[&1] + 6.0206).abs() < 0.001);
    }

    #[test]
    fn maps_a_native_device_to_an_installed_nearest_match() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="12"><LiveSet><Tracks>
            <AudioTrack><Name><EffectiveName Value="Audio"/></Name><DeviceChain><Devices><PluginDevice><Name Value="Utility"/></PluginDevice></Devices></DeviceChain></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let catalog = [PluginInfo {
            id: PluginId::Bundle("/plugins/Meridian.vst3".into()),
            name: "Meridian".into(),
            vendor: "Bitdepth Audio".into(),
            format: bitdepth_plugins::Format::Vst3,
            kind: bitdepth_plugins::Kind::Effect,
        }];
        let imported = map_with_catalog(&read(xml).unwrap(), &catalog);
        assert_eq!(imported.session.tracks[0].inserts[0].name, "Meridian");
        assert!(imported
            .report
            .items
            .iter()
            .any(|item| item.contains("Utility")));
    }

    #[test]
    fn reads_the_minor_version_live_writes() {
        for (minor, version) in [("10.0_377", 10), ("11.0_433", 11), ("12.0_12049", 12)] {
            let xml = format!(
                r#"<Ableton MajorVersion="5" MinorVersion="{minor}" Creator="Ableton Live"><LiveSet><Tracks/></LiveSet></Ableton>"#
            );
            assert_eq!(
                read(xml.as_bytes()).unwrap().live_version,
                version,
                "{minor}"
            );
        }
    }

    #[test]
    fn takes_a_note_pitch_from_its_key_track() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="11.0_433"><LiveSet><Tracks>
            <MidiTrack><Name><EffectiveName Value="Bass"/></Name><ArrangerAutomation><Events><MidiClip><CurrentStart Value="0"/><CurrentEnd Value="4"/><Notes><KeyTracks>
              <KeyTrack Id="0"><Notes><MidiNoteEvent Time="0" Duration="1" Velocity="100" NoteId="1"/><MidiNoteEvent Time="2" Duration="1" Velocity="90" NoteId="2"/></Notes><MidiKey Value="36"/></KeyTrack>
              <KeyTrack Id="1"><Notes><MidiNoteEvent Time="1" Duration="1" Velocity="80" NoteId="3"/></Notes><MidiKey Value="43"/></KeyTrack>
            </KeyTracks></Notes></MidiClip></Events></ArrangerAutomation></MidiTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map(&read(xml).unwrap());
        let keys: Vec<_> = imported.session.tracks[0].clips[0]
            .notes
            .iter()
            .map(|note| (note.beat, note.key))
            .collect();
        assert_eq!(keys, [(0.0, 36), (2.0, 36), (1.0, 43)]);
    }

    fn synth_catalog() -> Vec<PluginInfo> {
        vec![
            PluginInfo {
                id: PluginId::Vst3Class(
                    "/plugins/Synth.vst3".into(),
                    "123456789ABCDEF001020304FFFFFFFF".parse().unwrap(),
                ),
                name: "Synth".into(),
                vendor: "Example".into(),
                format: bitdepth_plugins::Format::Vst3,
                kind: bitdepth_plugins::Kind::Instrument,
            },
            PluginInfo {
                id: PluginId::AudioUnit(["aufx".into(), "Dly1".into(), "Exmp".into()]),
                name: "Tape Delay".into(),
                vendor: "Example".into(),
                format: bitdepth_plugins::Format::AudioUnit,
                kind: bitdepth_plugins::Kind::Effect,
            },
        ]
    }

    #[test]
    fn maps_a_vst3_device_by_its_uid_fields_with_its_processor_state() {
        // Live's layout: the preset (with an empty Name) before the plugin's own Name and Uid.
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="11.0_433"><LiveSet><Tracks>
            <MidiTrack><Name><EffectiveName Value="Keys"/></Name><DeviceChain><Devices>
              <PluginDevice Id="0"><On><Manual Value="false"/></On><UserName Value=""/>
                <PluginDesc><Vst3PluginInfo Id="0"><Preset><Vst3Preset Id="1">
                  <Uid><Fields.0 Value="305419896"/><Fields.1 Value="-1698898192"/><Fields.2 Value="16909060"/><Fields.3 Value="-1"/></Uid>
                  <ProcessorState>
                    DEADBEEF
                    0102
                  </ProcessorState>
                  <ControllerState>00FF</ControllerState>
                  <Name Value=""/>
                </Vst3Preset></Preset>
                <Name Value="Synth"/>
                <Uid><Fields.0 Value="305419896"/><Fields.1 Value="-1698898192"/><Fields.2 Value="16909060"/><Fields.3 Value="-1"/></Uid>
                </Vst3PluginInfo></PluginDesc>
                <ParameterList><PluginFloatParameter Id="0"><ParameterName Value="Cutoff"/><ParameterId Value="7"/><ParameterValue><Manual Value="0.25"/><AutomationTarget Id="40"/></ParameterValue></PluginFloatParameter></ParameterList>
              </PluginDevice>
            </Devices></DeviceChain></MidiTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map_with_catalog(&read(xml).unwrap(), &synth_catalog());
        let insert = &imported.session.tracks[0].inserts[0];
        assert_eq!(insert.name, "Synth");
        assert_eq!(
            insert.plugin,
            "/plugins/Synth.vst3#123456789ABCDEF001020304FFFFFFFF"
        );
        assert_eq!(&insert.state[..], [0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02]);
        assert!(insert.values.is_empty(), "the state carries the values");
        assert!(insert.bypass);
        assert_eq!(
            imported.report.items,
            ["Track ‘Keys’: VST3 plugin ‘Synth’’s editor state (its VST3 controller state) was not imported; its sound state was."]
        );
    }

    #[test]
    fn keeps_plugin_parameter_automation_on_its_insert_by_parameter_id() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="11.0_433"><LiveSet><Tracks>
            <MidiTrack><Name><EffectiveName Value="Keys"/></Name><DeviceChain><Devices>
              <PluginDevice Id="0"><On><Manual Value="true"/></On>
                <PluginDesc><Vst3PluginInfo Id="0"><Name Value="Synth"/>
                <Uid><Fields.0 Value="305419896"/><Fields.1 Value="-1698898192"/><Fields.2 Value="16909060"/><Fields.3 Value="-1"/></Uid>
                </Vst3PluginInfo></PluginDesc>
                <ParameterList>
                  <PluginFloatParameter Id="0"><ParameterId Value="7"/><ParameterValue><Manual Value="0.25"/><AutomationTarget Id="40"/></ParameterValue></PluginFloatParameter>
                  <PluginFloatParameter Id="1"><ParameterId Value="9"/><ParameterValue><Manual Value="0.5"/><AutomationTarget Id="41"/></ParameterValue></PluginFloatParameter>
                </ParameterList>
              </PluginDevice>
              <PluginDevice Id="1"><On><Manual Value="true"/></On>
                <PluginDesc><Vst3PluginInfo Id="0"><Name Value="Elsewhere"/>
                <Uid><Fields.0 Value="1"/><Fields.1 Value="2"/><Fields.2 Value="3"/><Fields.3 Value="4"/></Uid>
                </Vst3PluginInfo></PluginDesc>
                <ParameterList>
                  <PluginFloatParameter Id="0"><ParameterId Value="3"/><ParameterValue><Manual Value="0.1"/><AutomationTarget Id="50"/></ParameterValue></PluginFloatParameter>
                </ParameterList>
              </PluginDevice>
            </Devices></DeviceChain>
            <AutomationEnvelopes><Envelopes>
              <AutomationEnvelope><EnvelopeTarget><PointeeId Value="40"/></EnvelopeTarget><Automation><Events><FloatEvent Time="4" Value="1.5"/><FloatEvent Time="0" Value="0.2"/></Events></Automation></AutomationEnvelope>
              <AutomationEnvelope><EnvelopeTarget><PointeeId Value="50"/></EnvelopeTarget><Automation><Events><FloatEvent Time="0" Value="0.9"/></Events></Automation></AutomationEnvelope>
              <AutomationEnvelope><EnvelopeTarget><PointeeId Value="77"/></EnvelopeTarget><Automation><Events><FloatEvent Time="0" Value="0.9"/></Events></Automation></AutomationEnvelope>
            </Envelopes></AutomationEnvelopes>
            </MidiTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map_with_catalog(&read(xml).unwrap(), &synth_catalog());
        let track = &imported.session.tracks[0];
        assert!(
            track.automation.is_empty(),
            "plugin lanes wait for the loaded plugin"
        );
        let bp = |beat, value| Bp {
            beat,
            value,
            curve: 0.0,
        };
        assert_eq!(
            track.inserts[0].automation,
            BTreeMap::from([(7, vec![bp(0.0, 0.2), bp(4.0, 1.0)])]),
            "by the plugin's ParameterId, sorted, in 0…1"
        );
        assert_eq!(
            track.inserts[1].automation,
            BTreeMap::from([(3, vec![bp(0.0, 0.9)])]),
            "kept for a plugin that is not installed"
        );
        let report = imported.report.items.join("\n");
        assert!(
            report.contains(
                "Track ‘Keys’: 1 automation envelope(s) of ‘Elsewhere’ wait for the plugin"
            ),
            "{report}"
        );
        assert!(
            report.contains("Track ‘Keys’: 1 automation envelope(s) were not imported."),
            "the envelope with no target: {report}"
        );
    }

    #[test]
    fn maps_an_au_device_by_its_component_codes_with_its_class_info() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="12.0_12049"><LiveSet><Tracks>
            <AudioTrack><Name><EffectiveName Value="Gtr"/></Name><DeviceChain><Devices>
              <AuPluginDevice Id="0"><PluginDesc><AuPluginInfo Id="0"><Preset><AuPreset Id="0"><Buffer>3C706C6973742F3E</Buffer><Name Value=""/></AuPreset></Preset>
                <Name Value="Tape Delay"/><Manufacturer Value="Example"/>
                <ComponentType Value="1635083896"/><ComponentSubType Value="1147959601"/><ComponentManufacturer Value="1165520240"/>
              </AuPluginInfo></PluginDesc></AuPluginDevice>
            </Devices></DeviceChain></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map_with_catalog(&read(xml).unwrap(), &synth_catalog());
        let insert = &imported.session.tracks[0].inserts[0];
        assert_eq!(insert.plugin, "au:aufx/Dly1/Exmp");
        assert_eq!(&insert.state[..], b"<plist/>");
        assert!(!insert.bypass);
        assert!(
            imported.report.items.is_empty(),
            "{:?}",
            imported.report.items
        );
    }

    #[test]
    fn keeps_parameter_values_when_there_is_no_state_and_reports_what_is_missing() {
        let xml = br#"<Ableton MajorVersion="5" MinorVersion="11.0_433"><LiveSet><Tracks>
            <AudioTrack><Name><EffectiveName Value="Vox"/></Name><DeviceChain><Devices>
              <PluginDevice Id="0"><PluginDesc><Vst3PluginInfo Id="0"><Name Value="Lost"/>
                <Uid><Fields.0 Value="1"/><Fields.1 Value="2"/><Fields.2 Value="3"/><Fields.3 Value="4"/></Uid>
              </Vst3PluginInfo></PluginDesc>
              <ParameterList>
                <PluginFloatParameter Id="0"><ParameterId Value="3"/><ParameterValue><Manual Value="0.75"/></ParameterValue></PluginFloatParameter>
                <PluginFloatParameter Id="1"><ParameterId Value="-1"/><ParameterValue><Manual Value="0.5"/></ParameterValue></PluginFloatParameter>
              </ParameterList></PluginDevice>
              <PluginDevice Id="1"><PluginDesc><VstPluginInfo Id="0"><PlugName Value="Old Verb"/></VstPluginInfo></PluginDesc></PluginDevice>
              <AudioEffectGroupDevice Id="2"><UserName Value="Chain"/><Branches><AudioEffectBranch><DeviceChain><AudioToAudioDeviceChain><Devices>
                <PluginDevice Id="3"><PluginDesc><Vst3PluginInfo Id="0"><Name Value="Synth"/><Uid><Fields.0 Value="305419896"/><Fields.1 Value="-1698898192"/><Fields.2 Value="16909060"/><Fields.3 Value="-1"/></Uid></Vst3PluginInfo></PluginDesc></PluginDevice>
              </Devices></AudioToAudioDeviceChain></DeviceChain></AudioEffectBranch></Branches></AudioEffectGroupDevice>
              <Eq8 Id="4"><UserName Value=""/></Eq8>
            </Devices></DeviceChain></AudioTrack>
        </Tracks></LiveSet></Ableton>"#;
        let imported = map_with_catalog(&read(xml).unwrap(), &synth_catalog());
        let inserts = &imported.session.tracks[0].inserts;
        let names: Vec<_> = inserts
            .iter()
            .map(|i| (i.name.as_str(), i.plugin.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("Lost", "als:Lost"),
                ("Old Verb", "als:Old Verb"),
                ("Chain", "als:Chain"),
                ("EQ Eight", "als:EQ Eight"),
            ]
        );
        assert_eq!(inserts[0].values, BTreeMap::from([(3, 0.75)]));
        assert_eq!(
            imported.report.items,
            [
                "Track ‘Vox’: VST3 plugin ‘Lost’ is not installed here; its insert and state are kept as not installed.",
                "Track ‘Vox’: VST2 plugin ‘Old Verb’ was not imported (Bloom hosts VST3, CLAP and AU); a placeholder stands in its place.",
                "Track ‘Vox’: rack ‘Chain’ and the 1 device(s) in it were not imported (Bloom has no racks); a placeholder stands in its place.",
                "Track ‘Vox’: Live’s ‘EQ Eight’ has no Bloom equivalent installed; a placeholder stands in its place.",
            ]
        );
    }
}
