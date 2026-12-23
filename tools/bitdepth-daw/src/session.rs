//! The saved session: tracks (with their clips, mixer settings and
//! automation), musical time and the project file.

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::automation::{self, Envelope, Param};

pub mod groups;

pub const SESSION: &str = "session.json";
pub const SCENE_NAMES: [&str; 3] = ["Close", "Wide", "Wash"];

/// Shared so UI snapshots and undo steps can retain large plugin states cheaply.
pub type FxScenes = [Option<Arc<Vec<Insert>>>; SCENE_NAMES.len()];

fn no_scenes(scenes: &FxScenes) -> bool {
    scenes.iter().all(Option::is_none)
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Audio,
    Midi,
    /// A return (aux) track: fed by the other tracks' sends.
    Return,
    /// A group track: a bus its child tracks (those naming it as their
    /// `group`) sum into, folding them in the arrangement and the mixer.
    Group,
}

/// Input monitoring: In always hears the input, Auto hears it while the
/// track is armed and recording, Off never does.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Monitor {
    In,
    #[default]
    Auto,
    Off,
}

/// Fader gain: dB → linear, with −70 dB and below silent.
pub fn gain(db: f32) -> f32 {
    if db <= -70.0 {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// An immutable view of a session vector. Writers detach on first mutation;
/// readers and undo steps share the same allocation until the edit happens.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(transparent)]
pub struct SharedVec<T>(Arc<Vec<T>>);

impl<T> SharedVec<T> {
    pub fn same_version(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> Default for SharedVec<T> {
    fn default() -> Self {
        Vec::new().into()
    }
}

impl<T> From<Vec<T>> for SharedVec<T> {
    fn from(items: Vec<T>) -> Self {
        Self(Arc::new(items))
    }
}

impl<T> Deref for SharedVec<T> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        &self.0
    }
}

impl<T: Clone> DerefMut for SharedVec<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        Arc::make_mut(&mut self.0)
    }
}

impl<'a, T> IntoIterator for &'a SharedVec<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T: Clone> IntoIterator for &'a mut SharedVec<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<T: Clone> SharedVec<T> {
    pub fn into_vec(self) -> Vec<T> {
        Arc::unwrap_or_clone(self.0)
    }
}

impl<T: Clone> IntoIterator for SharedVec<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;
    fn into_iter(self) -> Self::IntoIter {
        self.into_vec().into_iter()
    }
}

pub type Tracks = SharedVec<Track>;

/// Per-track sharing keeps edits to one track independent of the size of the
/// rest of the project. A fader edit also shares this track's clip collection.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(transparent)]
pub struct Track(Arc<TrackData>);

impl Deref for Track {
    type Target = TrackData;
    fn deref(&self) -> &TrackData {
        &self.0
    }
}

impl DerefMut for Track {
    fn deref_mut(&mut self) -> &mut TrackData {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct TrackData {
    pub id: u32,
    pub kind: Kind,
    pub name: String,
    /// Audio clips (audio tracks), sorted by start; they never overlap.
    #[serde(default)]
    pub clips: SharedVec<Clip>,
    #[serde(default)]
    pub mute: bool,
    /// Record-armed: the next take lands here.
    #[serde(default)]
    pub arm: bool,
    /// Fader, dB (−70 and below is silence).
    #[serde(default)]
    pub volume_db: f32,
    /// Balance, −1 (left) … +1 (right).
    #[serde(default)]
    pub pan: f32,
    #[serde(
        default,
        skip_serializing_if = "crate::channel_strip::Settings::neutral"
    )]
    pub strip: crate::channel_strip::Settings,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub monitor: Monitor,
    /// The input port it records and monitors (`None` = the first one).
    #[serde(default)]
    pub input: Option<String>,
    /// A MIDI track's MIDI source, by name (`None`: every source).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_input: Option<String>,
    /// An instrument's stereo output pair as this audio track's input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_input: Option<PluginInput>,
    /// Detached by Restore stereo. Re-enabling the instrument reconnects this
    /// same mixer strip. Selecting a different input releases the association.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked_plugin_input: Option<ParkedPluginInput>,
    /// The output port it plays to (`None` = Main).
    #[serde(default)]
    pub output: Option<String>,
    /// Outboard gear in the track's path, after its plugins and before its fader.
    #[serde(default)]
    pub insert: Option<HwInsert>,
    /// The track's colour (an index into the palette); `None` uses its kind's.
    #[serde(default)]
    pub color: Option<u8>,
    /// The plugin chain, in order, between the track's source and its fader.
    #[serde(default)]
    pub inserts: Vec<Insert>,
    /// User-stored snapshots of this track's plugin chain in signal order.
    #[serde(default, skip_serializing_if = "no_scenes")]
    pub fx_scenes: FxScenes,
    /// Most recently stored or recalled slot. Later parameter edits are independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scene: Option<usize>,
    /// Record through the plugin chain (print it), not the dry input.
    #[serde(default)]
    pub print: bool,
    /// Send level to each return track, dB, by return id (absent = off).
    #[serde(default)]
    pub sends: BTreeMap<u32, f32>,
    /// Return tracks: sends feeding it tap the source track before its
    /// fader (pre) instead of after it (post).
    #[serde(default)]
    pub pre: bool,
    /// Automation envelopes, one per automated parameter.
    #[serde(default)]
    pub automation: Vec<Envelope>,
    /// The automation lanes shown under the track, in order.
    #[serde(default)]
    pub lanes: Vec<Param>,
    /// Whether those lanes are unfolded.
    #[serde(default)]
    pub show_lanes: bool,
    /// Frozen: the track plays this render of its clips through its
    /// plugins (a file in the project) instead of running them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<String>,
    /// Start beat of the frozen audio; older freezes follow their original clips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_start: Option<f64>,
    /// The group track this one sits in (its parent), by id. A group's
    /// descendants follow it contiguously in the track list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    /// A group track's children are hidden in the arrangement and mixer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folded: bool,
    /// The output it played to before it was first grouped (restored when
    /// it leaves its last group); `None` when it was never grouped.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub prior_output: Option<Option<String>>,
}

/// A field that is present, even as `null`, is `Some`.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// A plugin on a track: which one (the catalog's id, as text), what it is
/// called, its saved state, and whether it is bypassed (still loaded,
/// out of the signal path).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Insert {
    /// Unique in the session; automation and the engine name it by this.
    pub uid: u32,
    pub plugin: String,
    /// One preserves normal stereo hosting. More than one exposes discrete VST3 buses.
    #[serde(default = "one_bus", skip_serializing_if = "is_one_bus")]
    pub stereo_outputs: u8,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub bypass: bool,
    /// The plugin's own state, as it saved it.
    #[serde(default)]
    pub state: SharedVec<u8>,
    /// Normalized manual edits by the format's stable parameter ID. A component's
    /// state can lag a queued edit or be unavailable for a stateless plugin.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<u32, f64>,
    /// An instrument that takes only MIDI 1.0 is sent per-note expression
    /// as MPE, its member channels bent ±this many semitones (MPE's 48 by
    /// default; set it to the instrument's own range).
    #[serde(default = "mpe_bend", skip_serializing_if = "is_mpe_bend")]
    pub mpe_bend: f32,
}

/// MPE's default member pitch-bend range, semitones.
pub const MPE_BEND: f32 = 48.0;
fn mpe_bend() -> f32 {
    MPE_BEND
}
fn is_mpe_bend(v: &f32) -> bool {
    *v == MPE_BEND
}

fn one_bus() -> u8 {
    1
}
fn is_one_bus(n: &u8) -> bool {
    *n == 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PluginInput {
    pub track: u32,
    pub insert: u32,
    /// Zero-based stereo bus.
    pub bus: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedPluginInput {
    pub input: PluginInput,
    pub monitor: Monitor,
}

/// Outboard gear patched into a track (an Eventide on a return, say):
/// the track's audio goes out of port `send` and comes back on port
/// `ret`, delayed by the round trip, which the engine compensates.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct HwInsert {
    pub send: String,
    pub ret: String,
    /// Measured round trip, frames (0 = the device's reported latency).
    #[serde(default)]
    pub latency: u32,
}

/// A clip on a track, starting at beat `start` of the song. An audio clip
/// is a stretch of its file: from `offset` seconds into it, `length`
/// seconds long, with linear fades in and out (seconds) — it keeps its
/// sound when the tempo changes. A MIDI clip (no file) is musical: its
/// `offset`, `length` and fades are beats, so a tempo change keeps it and
/// its notes on the grid. [`Clip::span`] and [`Clip::skip`] give either
/// in beats; [`Clip::units`] turns beats into the clip's own unit.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Clip {
    pub id: u32,
    pub name: String,
    /// The audio file, relative to the project folder (empty: a MIDI clip).
    pub file: String,
    pub start: f64,
    /// Into the source: seconds (audio) or beats (MIDI).
    #[serde(default)]
    pub offset: f64,
    /// Seconds (audio) or beats (MIDI).
    pub length: f64,
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    /// A MIDI clip's notes (an audio clip has none and a file instead).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: SharedVec<Note>,
    /// A MIDI clip's recorded expression (sustain pedal, mod wheel, pitch
    /// bend, aftertouch), sorted by beat, on the notes' timeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expression: Vec<Expr>,
    /// An audio clip's pitch, as Ableton's clip Transpose: semitones,
    /// within [`TRANSPOSE`]. Its length and timing stay; 0 plays the
    /// file untouched.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transpose: i32,
    /// Fine pitch, cents within [`DETUNE`], on top of `transpose`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub detune: i32,
}

/// A clip's transpose range, semitones.
pub const TRANSPOSE: std::ops::RangeInclusive<i32> = -48..=48;
/// A clip's detune range, cents.
pub const DETUNE: std::ops::RangeInclusive<i32> = -50..=50;

fn is_zero(v: &i32) -> bool {
    *v == 0
}

/// A note in a MIDI clip, in beats from the start of the clip's source
/// (a clip trimmed at its start skips in by its `offset`).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Note {
    pub beat: f64,
    pub len: f64,
    pub key: u8,
    /// 0..=1 at full precision (a MIDI 2.0 keyboard's 16 bits survive).
    pub velocity: f32,
    /// Semitones from `key` the note starts at (MIDI 2.0's pitch
    /// attribute); 0 plays the key.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub tuning: f32,
    /// Its own pitch, timbre and pressure curves (per-note expression),
    /// at most one per kind, in beats from its start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expression: Vec<crate::note_expr::NoteCurve>,
}

impl Note {
    /// A plain note: no tuning, no per-note expression.
    pub fn new(beat: f64, len: f64, key: u8, velocity: f32) -> Self {
        Self {
            beat,
            len,
            key,
            velocity,
            tuning: 0.0,
            expression: Vec::new(),
        }
    }

    /// Whether it has per-note expression (a curve of any kind).
    pub fn expressive(&self) -> bool {
        !self.expression.is_empty()
    }
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

/// A controller move in a MIDI clip, in beats from the start of the
/// clip's source (as [`Note`]): from `beat` on, `kind` holds `value`.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Expr {
    pub beat: f64,
    pub kind: ExprKind,
    /// 0..=1 for a control change and pressure; −1..=1 for pitch bend.
    pub value: f32,
}

/// What an [`Expr`] moves.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ExprKind {
    /// MIDI control change `n` (CC64 is the sustain pedal, CC1 the mod wheel).
    Cc(u8),
    PitchBend,
    /// Channel pressure (aftertouch).
    Pressure,
}

impl ExprKind {
    pub const SUSTAIN: Self = Self::Cc(bitdepth_engine::event::cc::SUSTAIN);
    pub const MOD_WHEEL: Self = Self::Cc(bitdepth_engine::event::cc::MOD_WHEEL);

    /// Whether a take records it: the sustain pedal, mod wheel, pitch bend
    /// and aftertouch (other controllers play live only).
    pub fn recorded(self) -> bool {
        matches!(
            self,
            Self::SUSTAIN | Self::MOD_WHEEL | Self::PitchBend | Self::Pressure
        )
    }

    /// The engine event that sets it to `value`, on channel 0 (where the
    /// DAW plays every note).
    pub fn event(self, value: f32) -> bitdepth_engine::EventKind {
        use bitdepth_engine::EventKind;
        match self {
            Self::Cc(cc) => EventKind::Cc {
                channel: 0,
                cc,
                value: value.clamp(0.0, 1.0),
            },
            Self::PitchBend => EventKind::PitchBend {
                channel: 0,
                value: value.clamp(-1.0, 1.0),
            },
            Self::Pressure => EventKind::Pressure {
                channel: 0,
                value: value.clamp(0.0, 1.0),
            },
        }
    }
}

impl Clip {
    /// Its pitch change in cents (transpose and detune together); 0 for
    /// a MIDI clip, which has no audio to move.
    pub fn pitch_cents(&self) -> i32 {
        if self.is_midi() {
            0
        } else {
            self.transpose * 100 + self.detune
        }
    }

    /// The media library entry it plays: its file, or that file pitched
    /// (see [`crate::media::pitch`]).
    pub fn source(&self) -> std::borrow::Cow<'_, str> {
        crate::media::pitch::key(&self.file, self.pitch_cents())
    }

    /// A MIDI clip (notes, no file): its times are beats.
    pub fn is_midi(&self) -> bool {
        self.file.is_empty()
    }

    /// Beats in one unit of its `offset`, `length` and fades at `tempo`:
    /// 1 for a MIDI clip, a second's worth for an audio clip.
    fn beats_per_unit(&self, tempo: f64) -> f64 {
        if self.is_midi() {
            1.0
        } else {
            tempo / 60.0
        }
    }

    /// Its length in beats at `tempo`.
    pub fn span(&self, tempo: f64) -> f64 {
        self.length * self.beats_per_unit(tempo)
    }

    /// How far into its source it starts, in beats at `tempo`.
    pub fn skip(&self, tempo: f64) -> f64 {
        self.offset * self.beats_per_unit(tempo)
    }

    /// `beats` in its own unit (beats for MIDI, seconds for audio) at `tempo`.
    pub fn units(&self, beats: f64, tempo: f64) -> f64 {
        beats / self.beats_per_unit(tempo)
    }

    /// The beat it ends on at `tempo`.
    pub fn end(&self, tempo: f64) -> f64 {
        self.start + self.span(tempo)
    }

    /// Where the sustain pedal is down, in source beats: `[from, to)`
    /// spans, one still down at the last move running to `until`.
    pub fn sustained(&self, until: f64) -> Vec<(f64, f64)> {
        let mut spans = Vec::new();
        let mut down: Option<f64> = None;
        for x in self
            .expression
            .iter()
            .filter(|x| x.kind == ExprKind::SUSTAIN)
        {
            match (down, x.value >= 0.5) {
                (None, true) => down = Some(x.beat),
                (Some(from), false) => {
                    spans.push((from, x.beat));
                    down = None;
                }
                _ => {}
            }
        }
        if let Some(from) = down.filter(|from| *from < until) {
            spans.push((from, until));
        }
        spans
    }
}

#[cfg(test)]
mod expression_tests {
    use super::*;

    #[test]
    fn sustained_spans_follow_the_pedal() {
        let x = |beat, value| Expr {
            beat,
            kind: ExprKind::SUSTAIN,
            value,
        };
        let mut c = Clip {
            id: 1,
            name: String::new(),
            file: String::new(),
            start: 0.0,
            offset: 0.0,
            length: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        c.expression = vec![
            x(1.0, 1.0),
            x(1.5, 0.8),
            x(2.0, 0.0),
            Expr {
                beat: 2.5,
                kind: ExprKind::MOD_WHEEL,
                value: 1.0,
            },
            x(3.0, 1.0),
        ];
        assert_eq!(c.sustained(4.0), [(1.0, 2.0), (3.0, 4.0)]);
        assert_eq!(
            c.sustained(2.5),
            [(1.0, 2.0)],
            "a press past the end shows nothing"
        );
    }
}

impl Track {
    /// Whether `other` is this very version (shares its storage, unchanged).
    #[cfg(test)]
    pub fn same_version(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// A new track with default mixer settings.
    pub fn new(id: u32, kind: Kind, name: String) -> Self {
        Self(Arc::new(TrackData {
            id,
            kind,
            name,
            clips: Default::default(),
            mute: false,
            arm: false,
            volume_db: 0.0,
            pan: 0.0,
            strip: Default::default(),
            solo: false,
            monitor: Monitor::Auto,
            input: None,
            midi_input: None,
            plugin_input: None,
            parked_plugin_input: None,
            output: None,
            insert: None,
            color: None,
            inserts: Vec::new(),
            fx_scenes: Default::default(),
            last_scene: None,
            print: false,
            sends: BTreeMap::new(),
            pre: false,
            automation: Vec::new(),
            lanes: Vec::new(),
            show_lanes: false,
            frozen: None,
            frozen_start: None,
            group: None,
            folded: false,
            prior_output: None,
        }))
    }

    /// Input strips tune the assigned port even with monitoring off. A playback
    /// track with clips tunes its pre-insert playlist unless it hosts a guitar amp.
    pub fn tunes_device_input(&self) -> bool {
        self.kind == Kind::Audio
            && self.plugin_input.is_none()
            && ((self.clips.is_empty() && self.frozen.is_none())
                || self.inserts.iter().any(|i| {
                    i.vendor == "Bitdepth Audio"
                        && (i.name.eq_ignore_ascii_case("Anvil")
                            || i.name.eq_ignore_ascii_case("Halo"))
                }))
    }

    pub fn split_instrument(&self) -> Option<&Insert> {
        self.inserts
            .first()
            .filter(|i| self.kind == Kind::Midi && i.stereo_outputs > 1)
    }

    /// A routed audio track without clips monitors its instrument by default.
    /// After printing a take, Auto replays the clip until the track records again.
    pub fn hears_plugin_input(&self, recording: bool) -> bool {
        self.plugin_input.is_some()
            && self.frozen.is_none()
            && (self.monitor == Monitor::In
                || (self.monitor == Monitor::Auto
                    && (self.clips.is_empty() || (recording && self.arm))))
    }

    pub fn disconnect_plugin_input(&mut self) {
        self.plugin_input = None;
        self.parked_plugin_input = None;
        self.input = None;
        self.monitor = Monitor::Off;
        self.arm = false;
    }

    pub fn is_return(&self) -> bool {
        self.kind == Kind::Return
    }

    pub fn is_group(&self) -> bool {
        self.kind == Kind::Group
    }

    pub fn envelope(&self, param: Param) -> Option<&Envelope> {
        self.automation.iter().find(|e| e.param == param)
    }

    /// `param`'s envelope, made empty if it has none yet.
    pub fn envelope_mut(&mut self, param: Param) -> &mut Envelope {
        match self.automation.iter().position(|e| e.param == param) {
            Some(i) => &mut self.automation[i],
            None => {
                self.automation.push(Envelope::new(param));
                self.automation.last_mut().unwrap()
            }
        }
    }

    /// The parameter's manual value, normalised 0…1.
    pub fn manual(&self, param: Param) -> f32 {
        match param {
            Param::Volume => automation::volume_norm(self.volume_db),
            Param::Pan => automation::pan_norm(self.pan),
            Param::Send(r) => automation::send_norm(self.send_db(r)),
            // A plugin keeps its own value; the lane shows its default middle until it is read.
            Param::Plugin { .. } => 0.5,
        }
    }

    /// The parameter's value now: its envelope at `beat` if that plays,
    /// else the manual value.
    pub fn value(&self, param: Param, beat: f64) -> f32 {
        self.envelope(param)
            .filter(|e| e.plays())
            .and_then(|e| e.value_at(beat))
            .unwrap_or_else(|| self.manual(param))
    }

    /// Set the parameter's manual value from 0…1.
    pub fn set_manual(&mut self, param: Param, norm: f32) {
        let Some(level) = level(param, norm) else {
            return;
        };
        match param {
            Param::Volume => self.volume_db = level,
            Param::Pan => self.pan = level,
            // A send at the bottom is off: it has no entry.
            Param::Send(r) if level > -70.0 => {
                self.sends.insert(r, level);
            }
            Param::Send(r) => {
                self.sends.remove(&r);
            }
            Param::Plugin { .. } => {}
        }
    }

    /// Whether [`Self::set_manual`] with these would change nothing.
    pub fn manual_is(&self, param: Param, norm: f32) -> bool {
        let now = match param {
            Param::Volume => self.volume_db,
            Param::Pan => self.pan,
            Param::Send(r) => self.send_db(r),
            Param::Plugin { .. } => return true,
        };
        level(param, norm) == Some(now)
    }

    /// The send level to `ret`, dB (−70 = off).
    pub fn send_db(&self, ret: u32) -> f32 {
        self.sends.get(&ret).copied().unwrap_or(-70.0)
    }
}

/// `norm` (0…1) as the parameter's manual value in the session: dB (−70 is
/// off) or a balance. A plugin parameter has none here: its manual value
/// lives in the plugin (its state).
fn level(param: Param, norm: f32) -> Option<f32> {
    match param {
        Param::Volume => Some(automation::volume_db(norm)),
        Param::Pan => Some(automation::pan_value(norm)),
        Param::Send(_) => Some(automation::send_db(norm)),
        Param::Plugin { .. } => None,
    }
}

/// The letter of each return track, in order: A, B, C …
pub fn return_letters(tracks: &[Track]) -> Vec<(u32, char)> {
    tracks
        .iter()
        .filter(|t| t.is_return())
        .enumerate()
        .map(|(i, t)| (t.id, (b'A' + (i as u8 % 26)) as char))
        .collect()
}

/// Musical time: tempo (quarter notes per minute), meter, the editing
/// grid (1 = one bar, else a note value: 4 = quarter notes, 16 =
/// sixteenths), the metronome, the loop region and the start marker
/// (beats; play starts there and stop returns there).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Transport {
    pub tempo: f64,
    pub num: u32,
    pub den: u32,
    pub grid: u32,
    pub metronome: bool,
    #[serde(rename = "loop")]
    pub looping: bool,
    pub loop_start: f64,
    pub loop_len: f64,
    pub start: f64,
}

/// Global key and chord changes, addressed in quarter-note beats. Empty
/// tracks serialize away so older sessions keep their compact shape.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HarmonyTrack {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<HarmonyKey>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chords: Vec<HarmonyChord>,
}

/// A key signature that remains active until the next key event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HarmonyKey {
    pub beat: f64,
    pub key: String,
}

/// A chord symbol that remains active until the next chord event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HarmonyChord {
    pub beat: f64,
    pub chord: String,
}

impl HarmonyTrack {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.chords.is_empty()
    }

    /// Validate ordering and syntax before a track is committed to a session.
    pub fn check(&self) -> Result<(), String> {
        fn ordered<T>(items: &[T], beat: impl Fn(&T) -> f64, what: &str) -> Result<(), String> {
            let mut last = -1.0;
            for item in items {
                let at = beat(item);
                if !at.is_finite() || at < 0.0 || at <= last {
                    return Err(format!(
                        "{what} beats must be finite, nonnegative, and strictly increasing"
                    ));
                }
                last = at;
            }
            Ok(())
        }
        ordered(&self.keys, |x| x.beat, "key")?;
        ordered(&self.chords, |x| x.beat, "chord")?;
        for chord in &self.chords {
            chord
                .chord
                .parse::<stave_harmony::SpelledChord>()
                .map_err(|e| format!("invalid chord {:?}: {e}", chord.chord))?;
        }
        for key in &self.keys {
            parse_harmony_key(&key.key).map_err(|e| format!("invalid key {:?}: {e}", key.key))?;
        }
        Ok(())
    }
}

/// Parse the deliberately small, explicit key-name grammar used in sessions.
pub fn parse_harmony_key(text: &str) -> Result<stave_harmony::Key, String> {
    use stave_harmony::{Key, Mode, PitchClass};
    let text = text.trim();
    let root_end = text
        .char_indices()
        .skip(1)
        .find_map(|(i, c)| (!matches!(c, '#' | 'b' | '♯' | '♭')).then_some(i))
        .unwrap_or(text.len());
    let (root, mode) = text.split_at(root_end);
    let mode = if mode.trim().is_empty() {
        "major"
    } else {
        mode.trim()
    };
    let chord = root
        .parse::<stave_harmony::SpelledChord>()
        .map_err(|e| e.to_string())?;
    if chord.root.pitch.value() >= 12 {
        return Err("invalid tonic".into());
    }
    let mode = match mode.to_ascii_lowercase().as_str() {
        "major" | "maj" => Mode::Major,
        "minor" | "min" => Mode::Minor,
        "dorian" => Mode::Dorian,
        "phrygian" => Mode::Phrygian,
        "lydian" => Mode::Lydian,
        "mixolydian" => Mode::Mixolydian,
        "locrian" => Mode::Locrian,
        "harmonic minor" => Mode::HarmonicMinor,
        "melodic minor" => Mode::MelodicMinor,
        _ => return Err("expected major, minor, or a named mode".into()),
    };
    Ok(Key {
        tonic: PitchClass::new(chord.root.pitch.value()).unwrap(),
        mode,
    })
}

impl Default for Transport {
    fn default() -> Self {
        Transport {
            tempo: 120.0,
            num: 4,
            den: 4,
            grid: 4,
            metronome: false,
            looping: false,
            loop_start: 0.0,
            loop_len: 16.0,
            start: 0.0,
        }
    }
}

impl Transport {
    /// Seconds in one bar.
    pub fn bar_seconds(&self) -> f64 {
        60.0 / self.tempo * f64::from(self.num) * 4.0 / f64::from(self.den)
    }
    /// Seconds of `beats`.
    pub fn seconds(&self, beats: f64) -> f64 {
        beats * 60.0 / self.tempo
    }
    /// "bar. beat. sixteenth" (1-based), as Ableton's arrangement position.
    pub fn position(&self, seconds: f64) -> (u32, u32, u32) {
        let beat_s = 60.0 / self.tempo * 4.0 / f64::from(self.den);
        let beats = (seconds / beat_s).max(0.0);
        let bar = (beats / f64::from(self.num)) as u32;
        let beat = beats as u32 % self.num;
        // Sixteenths within the beat: four in a quarter, two in an eighth.
        let six = (beats.fract() * 16.0 / f64::from(self.den)) as u32;
        (bar + 1, beat + 1, six + 1)
    }
    pub fn check(&self) -> Result<(), String> {
        if !(20.0..=999.0).contains(&self.tempo) {
            return Err(format!("tempo must be 20–999 BPM, not {}", self.tempo));
        }
        if !(1..=32).contains(&self.num) || ![1, 2, 4, 8, 16, 32].contains(&self.den) {
            return Err(format!("no {}/{} meter", self.num, self.den));
        }
        if !(self.loop_start >= 0.0 && self.loop_len > 0.0 && self.start >= 0.0) {
            return Err(
                "the loop needs a length and the markers must be at or after the start".into(),
            );
        }
        if ![0, 1, 2, 4, 8, 16, 32].contains(&self.grid) {
            return Err(format!(
                "grid is 0 (adaptive), 1 (bar) or a note value 2, 4, 8, 16, 32, not {}",
                self.grid
            ));
        }
        Ok(())
    }
}

/// The project file's format. 1 (and files without a version): MIDI
/// clips' offset, length and fades in seconds. 2: in beats. 3: notes
/// may carry a tuning and per-note expression curves (a format 2 file
/// reads unchanged: it has neither). 4: group tracks (a track may name
/// its `group`; a format 3 file has none and reads unchanged).
pub const FORMAT: u32 = 4;

/// The session: what a project file (`session.json`) and the recovery
/// journal hold, what the studio edits, and what an undo step puts back.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    /// The file's [`FORMAT`]; older files are migrated as they load.
    #[serde(default = "legacy_format")]
    pub format: u32,
    pub next: u32,
    /// The next clip id.
    #[serde(default)]
    pub next_clip: u32,
    #[serde(default)]
    pub transport: Transport,
    /// Global harmony lanes, in beats; absent from older files.
    #[serde(default, skip_serializing_if = "HarmonyTrack::is_empty")]
    pub harmony: HarmonyTrack,
    #[serde(default)]
    pub main_db: f32,
    #[serde(default, skip_serializing_if = "crate::channel_strip::Master::neutral")]
    pub main_strip: crate::channel_strip::Master,
    pub tracks: Tracks,
    /// Controller knobs mapped to plugin parameters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub knobs: Vec<Knob>,
    /// ARA plug-ins' saved state (Melodyne's edits), by the archive id
    /// the plug-in wrote it under (see `ara`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ara: BTreeMap<String, SharedVec<u8>>,
}

/// A controller knob mapped to a plugin parameter: control change `cc`
/// (any channel) sets parameter `index` of insert `uid` (0..127 → 0..1),
/// or, with `fader`, the volume fader of track `uid` (a group fader).
/// The knob's travel covers `lo..hi` of the target (per mille of its range).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Knob {
    pub cc: u8,
    pub uid: u32,
    pub index: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fader: bool,
    #[serde(default, skip_serializing_if = "is_low")]
    pub lo: u16,
    #[serde(default = "full", skip_serializing_if = "is_full")]
    pub hi: u16,
}
impl Knob {
    /// The target value (0..1) for a controller value (0..1).
    pub fn value(&self, v: f32) -> f32 {
        let (lo, hi) = (
            f32::from(self.lo.min(1000)) / 1000.0,
            f32::from(self.hi.min(1000)) / 1000.0,
        );
        (lo + v.clamp(0.0, 1.0) * (hi - lo)).clamp(0.0, 1.0)
    }
}
fn is_low(v: &u16) -> bool {
    *v == 0
}
fn full() -> u16 {
    1000
}
fn is_full(v: &u16) -> bool {
    *v == 1000
}

fn legacy_format() -> u32 {
    1
}

impl Default for Session {
    fn default() -> Self {
        Session {
            format: FORMAT,
            next: 0,
            next_clip: 0,
            transport: Transport::default(),
            harmony: HarmonyTrack::default(),
            main_db: 0.0,
            main_strip: Default::default(),
            tracks: Tracks::default(),
            knobs: Vec::new(),
            ara: BTreeMap::new(),
        }
    }
}

impl Session {
    /// A project file from its JSON, migrated to the current [`FORMAT`].
    /// Its format is read first, so a file from a newer Bloom (whose
    /// tracks this one may not understand) is refused for what it is,
    /// never half-read.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Header {
            format: Option<serde_json::Value>,
        }
        let header: Header = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        match header.format.as_ref().map(serde_json::Value::as_u64) {
            None => {}
            Some(Some(n)) if n > u64::from(FORMAT) => {
                return Err(format!(
                    "the project was saved by a newer Bloom (format {n}; this one reads up to {FORMAT})"
                ));
            }
            Some(Some(n)) if n >= 1 => {}
            Some(_) => {
                return Err(format!(
                    "the project file is damaged: its format is {}, not 1 to {FORMAT}",
                    header.format.unwrap_or_default()
                ));
            }
        }
        let mut file: Session = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        file.migrate();
        groups::check(&file.tracks).map_err(|e| format!("the project file is damaged: {e}"))?;
        file.harmony
            .check()
            .map_err(|e| format!("the project file is damaged: {e}"))?;
        Ok(file)
    }

    /// Bring an older file up to [`FORMAT`]: format 1 kept MIDI clips in
    /// seconds, which the file's own tempo turns into beats exactly.
    fn migrate(&mut self) {
        if self.format < 2 {
            let per_second = self.transport.tempo / 60.0;
            for c in self
                .tracks
                .iter_mut()
                .flat_map(|t| t.clips.iter_mut())
                .filter(|c| c.is_midi())
            {
                c.offset *= per_second;
                c.length *= per_second;
                c.fade_in *= per_second;
                c.fade_out *= per_second;
            }
        }
        self.format = FORMAT;
    }
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn a_format_1_project_keeps_its_midi_clips_on_their_beats_and_audio_in_seconds() {
        // At 90 BPM a 2 s MIDI clip spans 3 beats, skipping in 1 s = 1.5 beats.
        let old = br#"{"next": 3, "next_clip": 2, "transport": {"tempo": 90.0},
            "tracks": [
              {"id": 1, "kind": "midi", "name": "Keys", "clips": [{"id": 1, "name": "Keys 1", "file": "", "start": 4.0, "offset": 1.0, "length": 2.0,
                "notes": [{"beat": 2.0, "len": 1.0, "key": 60, "velocity": 0.8}]}]},
              {"id": 2, "kind": "audio", "name": "Gtr", "clips": [{"id": 2, "name": "Take 1", "file": "Take 1.wav", "start": 0.0, "offset": 0.5, "length": 2.0, "fade_in": 0.1}]}
            ]}"#;
        let f = Session::parse(old).unwrap();
        assert_eq!(f.format, FORMAT);
        let midi = &f.tracks[0].clips[0];
        assert_eq!((midi.start, midi.offset, midi.length), (4.0, 1.5, 3.0));
        assert_eq!(midi.end(90.0), 7.0, "where it ended at the file's tempo");
        assert_eq!(midi.notes[0].beat, 2.0, "notes were beats already");
        let audio = &f.tracks[1].clips[0];
        assert_eq!(
            (audio.offset, audio.length, audio.fade_in),
            (0.5, 2.0, 0.1),
            "audio stays in seconds"
        );
    }

    /// The note shapes, pinned both ways: a format 2 note (and a plain
    /// note now) and a format 3 note with tuning and expression.
    const PLAIN: &str = r#"{"beat":2.0,"len":1.0,"key":60,"velocity":0.8}"#;
    const EXPRESSIVE: &str = r#"{"beat":0.5,"len":2.0,"key":64,"velocity":0.75001144,"tuning":-0.5,"expression":[{"kind":"pitch","points":[[0.0,0.0],[0.25,2.0]]},{"kind":"pressure","points":[[0.0,0.25],[1.5,1.0]]}]}"#;

    fn expressive() -> Note {
        use crate::note_expr::{set_curve, NoteExprKind};
        let mut n = Note::new(0.5, 2.0, 64, 49_152.0 / 65_535.0);
        n.tuning = -0.5;
        set_curve(
            &mut n.expression,
            NoteExprKind::Pressure,
            vec![[0.0, 0.25], [1.5, 1.0]],
        );
        set_curve(
            &mut n.expression,
            NoteExprKind::Pitch,
            vec![[0.0, 0.0], [0.25, 2.0]],
        );
        n
    }

    #[test]
    fn notes_read_and_write_their_golden_shapes() {
        let plain = Note::new(2.0, 1.0, 60, 0.8);
        assert_eq!(serde_json::to_string(&plain).unwrap(), PLAIN);
        assert_eq!(serde_json::from_str::<Note>(PLAIN).unwrap(), plain);
        assert_eq!(serde_json::to_string(&expressive()).unwrap(), EXPRESSIVE);
        assert_eq!(
            serde_json::from_str::<Note>(EXPRESSIVE).unwrap(),
            expressive()
        );
        assert_eq!(
            expressive().velocity,
            0.75001144,
            "16-bit velocity survives"
        );
    }

    #[test]
    fn a_format_2_project_reads_unchanged_and_writes_as_the_current_format() {
        let mut f = Session {
            next: 2,
            ..Default::default()
        };
        let mut t = Track::new(1, Kind::Midi, "Keys".into());
        t.clips.push(Clip {
            id: 1,
            name: "Keys 1".into(),
            file: String::new(),
            start: 0.0,
            offset: 0.0,
            length: 4.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: vec![Note::new(2.0, 1.0, 60, 0.8), Note::new(3.0, 0.5, 62, 1.0)].into(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        f.tracks.push(t);
        let now = serde_json::to_string(&f).unwrap();
        assert!(now.contains(r#""format":4"#));
        assert!(now.contains(PLAIN), "a plain note writes format 2's shape");
        let old = now.replace(r#""format":4"#, r#""format":2"#);
        let read = Session::parse(old.as_bytes()).unwrap();
        assert_eq!(read.format, 4);
        assert_eq!(serde_json::to_string(&read).unwrap(), now);
        // And an expressive note round-trips through a whole file.
        f.tracks[0].clips[0].notes.push(expressive());
        let json = serde_json::to_string(&f).unwrap();
        assert!(json.contains(EXPRESSIVE));
        let back = Session::parse(json.as_bytes()).unwrap();
        assert_eq!(back.tracks[0].clips[0].notes[2], expressive());
    }

    #[test]
    fn the_file_keeps_its_fields_in_their_order() {
        let mut f = Session {
            next: 3,
            ..Default::default()
        };
        f.tracks.push(Track::new(1, Kind::Audio, "Gtr".into()));
        f.knobs.push(Knob {
            cc: 20,
            uid: 1,
            index: 0,
            fader: true,
            lo: 0,
            hi: 1000,
        });
        let json = serde_json::to_string(&f).unwrap();
        let at: Vec<usize> = [
            "{\"format\":4,",
            "\"next\":3,",
            "\"next_clip\":0,",
            "\"transport\":{",
            "\"main_db\":0.0,",
            "\"tracks\":[{\"id\":1,",
            "\"knobs\":[{\"cc\":20,\"uid\":1,\"index\":0,\"fader\":true}]}",
        ]
        .iter()
        .map(|part| {
            json.find(part)
                .unwrap_or_else(|| panic!("{part} in {json}"))
        })
        .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{at:?} in {json}");
    }

    #[test]
    fn a_clips_pitch_round_trips_and_older_sessions_load_unpitched() {
        let mut f = Session {
            next: 2,
            ..Default::default()
        };
        let mut t = Track::new(1, Kind::Audio, "Vox".into());
        t.clips.push(Clip {
            id: 1,
            name: "Take 1".into(),
            file: "Take 1.wav".into(),
            start: 0.0,
            offset: 0.0,
            length: 2.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: -5,
            detune: 12,
        });
        let unpitched = Clip {
            id: 2,
            transpose: 0,
            detune: 0,
            ..t.clips[0].clone()
        };
        t.clips.push(unpitched);
        f.tracks.push(t);
        let json = String::from_utf8(serde_json::to_vec(&f).unwrap()).unwrap();
        assert_eq!(
            json.matches("\"transpose\"").count(),
            1,
            "an unpitched clip writes no pitch: {json}"
        );
        let back = Session::parse(json.as_bytes()).unwrap();
        let c = &back.tracks[0].clips;
        assert_eq!(
            (c[0].transpose, c[0].detune, c[0].pitch_cents()),
            (-5, 12, -488)
        );
        assert_eq!((c[1].transpose, c[1].detune), (0, 0));
        assert_eq!(c[1].source(), "Take 1.wav", "unpitched plays its file");
        // A session written before clips had a pitch.
        let old = json
            .replace(",\"transpose\":-5", "")
            .replace(",\"detune\":12", "");
        assert!(!old.contains("transpose"));
        let back = Session::parse(old.as_bytes()).unwrap();
        assert_eq!(
            (
                back.tracks[0].clips[0].transpose,
                back.tracks[0].clips[0].detune
            ),
            (0, 0)
        );
    }

    #[test]
    fn a_current_project_loads_unchanged_and_a_newer_one_is_refused() {
        let mut f = Session {
            next: 2,
            ..Default::default()
        };
        let mut t = Track::new(1, Kind::Midi, "Keys".into());
        t.clips.push(Clip {
            id: 1,
            name: String::new(),
            file: String::new(),
            start: 0.0,
            offset: 1.0,
            length: 4.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        });
        f.tracks.push(t);
        let json = serde_json::to_vec(&f).unwrap();
        let back = Session::parse(&json).unwrap();
        assert_eq!(
            (
                back.format,
                back.tracks[0].clips[0].offset,
                back.tracks[0].clips[0].length
            ),
            (FORMAT, 1.0, 4.0)
        );
        let newer = String::from_utf8(json)
            .unwrap()
            .replace(&format!("\"format\":{FORMAT}"), "\"format\":99");
        assert!(Session::parse(newer.as_bytes())
            .err()
            .unwrap()
            .contains("newer Bloom"));
    }

    #[test]
    fn the_position_counts_sixteenths_within_the_meters_beat() {
        // 120 BPM: a quarter is 0.5 s, a sixteenth 0.125 s.
        let four = Transport::default();
        assert_eq!(four.position(0.0), (1, 1, 1));
        assert_eq!(
            four.position(2.0 + 0.375),
            (2, 1, 4),
            "the last sixteenth of bar 2's first beat"
        );
        // 6/8: a beat is an eighth (0.25 s), holding two sixteenths.
        let six_eight = Transport {
            num: 6,
            den: 8,
            ..Transport::default()
        };
        assert_eq!(six_eight.position(0.125), (1, 1, 2));
        assert_eq!(six_eight.position(0.25), (1, 2, 1));
        assert_eq!(six_eight.position(1.5), (2, 1, 1), "a 6/8 bar is 1.5 s");
        assert!((0..400)
            .map(|i| six_eight.position(f64::from(i) * 0.01).2)
            .all(|s| s <= 2));
    }

    #[test]
    fn the_adaptive_grid_is_a_valid_transport() {
        let t = Transport {
            grid: 0,
            ..Transport::default()
        };
        assert!(t.check().is_ok());
        assert!(Transport {
            grid: 3,
            ..Transport::default()
        }
        .check()
        .is_err());
    }

    #[test]
    fn a_tempo_change_keeps_midi_clips_on_the_grid_and_audio_in_time() {
        let midi = Clip {
            id: 1,
            name: String::new(),
            file: String::new(),
            start: 4.0,
            offset: 1.0,
            length: 4.0,
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        let audio = Clip {
            file: "a.wav".into(),
            length: 2.0,
            ..midi.clone()
        };
        for tempo in [60.0, 97.0, 180.0] {
            assert_eq!(
                (midi.end(tempo), midi.skip(tempo)),
                (8.0, 1.0),
                "{tempo} BPM"
            );
            assert!((audio.end(tempo) - (4.0 + 2.0 * tempo / 60.0)).abs() < 1e-12);
            assert!((audio.units(audio.span(tempo), tempo) - 2.0).abs() < 1e-12);
        }
    }

    #[test]
    fn harmony_lanes_validate_names_and_strict_beat_order() {
        let track = HarmonyTrack {
            keys: vec![HarmonyKey {
                beat: 0.0,
                key: "D harmonic minor".into(),
            }],
            chords: vec![
                HarmonyChord {
                    beat: 0.0,
                    chord: "Dm7".into(),
                },
                HarmonyChord {
                    beat: 4.0,
                    chord: "A7b9".into(),
                },
            ],
        };
        assert!(track.check().is_ok());
        assert!(parse_harmony_key("F# harmonic minor").is_ok());
        assert!(HarmonyTrack {
            chords: vec![HarmonyChord {
                beat: 0.0,
                chord: "Cmaj7#".into()
            }],
            ..Default::default()
        }
        .check()
        .is_err());
        assert!(HarmonyTrack {
            keys: vec![
                HarmonyKey {
                    beat: 2.0,
                    key: "C dorian".into()
                },
                HarmonyKey {
                    beat: 2.0,
                    key: "D minor".into()
                }
            ],
            ..Default::default()
        }
        .check()
        .is_err());
    }

    #[test]
    fn old_sessions_without_harmony_load_and_new_empty_tracks_are_omitted() {
        let mut session = Session::default();
        let json = serde_json::to_string(&session).unwrap();
        assert!(!json.contains("harmony"));
        session = Session::parse(json.as_bytes()).unwrap();
        assert!(session.harmony.is_empty());
    }
}
