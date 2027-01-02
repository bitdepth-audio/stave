//! Track presets: a new track with a plugin chain on it, each plugin on a
//! named factory preset, as one undo step — Track › New Track from
//! Preset, `POST /api/track-preset` and bloom-mcp's `add_track_preset`.
//!
//! * Every plugin is found in the catalog before anything changes: one
//!   that is not installed refuses the whole preset, naming it.
//! * A plugin's presets are its program list, which only an open plugin
//!   reads (on the main thread). So each insert's preset is queued by
//!   name and applied at the next plugin sync there, once the plugin is
//!   open. A plugin that lists no preset by that name raises a plugin
//!   error naming both, and keeps its defaults.

use serde::Serialize;

use super::notice::Domain;
use super::{lock, Shared, Studio};
use crate::session::Kind;

/// One plugin of a track preset's chain.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Slot {
    /// The Bitdepth plugin's name, as the picker shows it ("Alnico").
    pub plugin: &'static str,
    /// The factory preset it opens on.
    pub preset: &'static str,
}

/// A built-in track preset.
#[derive(Clone, Copy, Debug)]
pub struct TrackPreset {
    /// Its name, and the new track's.
    pub name: &'static str,
    pub kind: Kind,
    /// The inserts, in order (an instrument first).
    pub chain: &'static [Slot],
}

const fn slot(plugin: &'static str, preset: &'static str) -> Slot {
    Slot { plugin, preset }
}

/// The built-in track presets.
pub const TRACK_PRESETS: &[TrackPreset] = &[
    TrackPreset {
        name: "Guitar Rig",
        kind: Kind::Midi,
        chain: &[
            slot("Alnico", "BRIDGE HUMBUCKER"),
            slot("Anvil", "CLASSIC"),
            slot("Tolex", "PLEXI SHRED"),
        ],
    },
    TrackPreset {
        name: "Bass Rig",
        kind: Kind::Midi,
        chain: &[slot("Alnico", "BASS 4 FINGER"), slot("Tolex", "INIT")],
    },
];

/// A preset waiting for its plugin to open.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub uid: u32,
    pub plugin: &'static str,
    pub preset: &'static str,
}

/// A track preset as `GET /api/track-presets` lists it.
#[derive(Debug, Serialize)]
pub struct Listed {
    pub name: &'static str,
    pub kind: &'static str,
    pub chain: &'static [Slot],
    /// The chain's plugins that are not installed (adding it is refused
    /// while any are).
    pub missing: Vec<&'static str>,
}

/// The catalog id to insert Bitdepth plugin `name` by: its VST3 (the
/// format its presets come through), else its CLAP.
fn plugin_id(catalog: &[bitdepth_plugins::PluginInfo], name: &str) -> Option<String> {
    use bitdepth_plugins::Format;
    let mut found: Vec<_> = catalog
        .iter()
        .filter(|p| {
            let shown = p.name.strip_prefix("Bitdepth").unwrap_or(&p.name).trim();
            p.is_bitdepth() && shown.eq_ignore_ascii_case(name) && p.format != Format::AudioUnit
        })
        .collect();
    found.sort_by_key(|p| p.format != Format::Vst3);
    found.first().map(|p| p.id.to_string())
}

/// Preset `name`'s index in a plugin's list (case aside).
pub fn preset_index(presets: &[String], name: &str) -> Option<usize> {
    presets
        .iter()
        .position(|p| p.trim().eq_ignore_ascii_case(name))
}

/// The track presets, with what each lacks here.
pub fn track_presets(st: &Shared) -> Vec<Listed> {
    let s = lock(st);
    TRACK_PRESETS
        .iter()
        .map(|t| Listed {
            name: t.name,
            kind: match t.kind {
                Kind::Audio => "audio",
                Kind::Midi => "midi",
                Kind::Return => "return",
                Kind::Group => "group",
            },
            chain: t.chain,
            missing: t
                .chain
                .iter()
                .filter(|c| plugin_id(&s.catalog, c.plugin).is_none())
                .map(|c| c.plugin)
                .collect(),
        })
        .collect()
}

/// Add track preset `name` (case aside) below the selected track, and
/// select it; the new track's id. See the module's notes.
pub fn add_track_preset(st: &Shared, name: &str) -> Result<u32, String> {
    let preset = TRACK_PRESETS
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| {
            let known: Vec<&str> = TRACK_PRESETS.iter().map(|t| t.name).collect();
            format!("no track preset `{name}` (there are: {})", known.join(", "))
        })?;
    let mut s = lock(st);
    let mut chain = Vec::with_capacity(preset.chain.len());
    for c in preset.chain {
        let id = plugin_id(&s.catalog, c.plugin).ok_or_else(|| {
            format!(
                "{} is not installed: install the Bitdepth plugins (Settings → Plugins → Rescan)",
                c.plugin
            )
        })?;
        let shown = s.plugin_label(&id)?;
        chain.push((id, shown, c));
    }
    s.checkpoint("Add track preset", None);
    let track = s.place_track(preset.kind);
    let ti = s.track_index(track)?;
    s.session.tracks[ti].name = preset.name.to_string();
    for (id, shown, c) in chain {
        let uid = s.place_insert(ti, &id, shown, Vec::new());
        s.named_presets.push(Named {
            uid,
            plugin: c.plugin,
            preset: c.preset,
        });
    }
    s.inserts_changed();
    s.apply_named_presets();
    Ok(track)
}

impl Studio {
    /// Select each queued preset by name on its open plugin, if this is the
    /// main thread. One whose plugin is not open yet waits (while its
    /// insert is in the session).
    pub(super) fn apply_named_presets(&mut self) {
        if self.named_presets.is_empty() {
            return;
        }
        let Some(host) = self.plugins.get() else {
            return;
        };
        let mut waiting = Vec::new();
        let mut applied = false;
        for n in std::mem::take(&mut self.named_presets) {
            match host.plugin_mut(n.uid) {
                Some(p) => match preset_index(p.control.presets(), n.preset) {
                    Some(i) if p.control.apply_preset(i) => applied = true,
                    Some(_) => self.notices.fail(
                        Domain::Plugin,
                        format!("{} did not take its preset {}", n.plugin, n.preset),
                    ),
                    None => self.notices.fail(
                        Domain::Plugin,
                        format!(
                            "{} has no preset {}: update the Bitdepth plugins",
                            n.plugin, n.preset
                        ),
                    ),
                },
                None if self
                    .session
                    .tracks
                    .iter()
                    .any(|t| t.inserts.iter().any(|i| i.uid == n.uid)) =>
                {
                    waiting.push(n);
                }
                None => {}
            }
        }
        self.named_presets = waiting;
        if applied {
            self.save();
        }
    }
}
