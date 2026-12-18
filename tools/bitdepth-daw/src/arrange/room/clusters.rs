//! Smart clustering & room filters for large multi-track sessions (e.g. 167 tracks):
//! groups drum multi-outs, stereo guitars, vocal stacks, basses, synths, pedals, and
//! return busses into focused stage bays with smooth camera fly-in.

use std::collections::{BTreeMap, HashMap};

use super::instruments::{Archetype, classify};
use crate::session::Track;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomFilter {
    #[default]
    All,
    Active,
    Armed,
    Groups,
}

impl RoomFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Active, Self::Armed, Self::Groups];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Active => "Active",
            Self::Armed => "Armed",
            Self::Groups => "Groups",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ClusterKey {
    DrumKit,
    BassRig,
    GuitarLeft,
    GuitarRight,
    VocalBooth,
    SynthRack,
    ModularFx,
    ReturnBus,
    Pedestal,
}

impl ClusterKey {
    pub fn label(self) -> &'static str {
        match self {
            Self::DrumKit => "Drum Kit",
            Self::BassRig => "Bass Rig",
            Self::GuitarLeft => "Guitars L",
            Self::GuitarRight => "Guitars R",
            Self::VocalBooth => "Vocal Booth",
            Self::SynthRack => "Synths & Keys",
            Self::ModularFx => "Pedals & FX",
            Self::ReturnBus => "Return Busses",
            Self::Pedestal => "Empty MIDI",
        }
    }

    pub fn archetype(self) -> Archetype {
        match self {
            Self::DrumKit => Archetype::DrumKit,
            Self::BassRig => Archetype::BassRig,
            Self::GuitarLeft | Self::GuitarRight => Archetype::GuitarRig,
            Self::VocalBooth => Archetype::VocalMic,
            Self::SynthRack => Archetype::SynthKeys,
            Self::ModularFx => Archetype::ModularFx,
            Self::ReturnBus => Archetype::ReturnTower,
            Self::Pedestal => Archetype::Pedestal,
        }
    }

    pub fn default_slot(self) -> (f32, f32) {
        match self {
            Self::DrumKit => (0.0, -2.0),
            Self::BassRig => (-1.3, -0.7),
            Self::GuitarLeft => (-3.4, 0.3),
            Self::GuitarRight => (3.4, 0.3),
            Self::VocalBooth => (0.0, 1.5),
            Self::SynthRack => (1.8, -0.8),
            Self::ModularFx => (-1.8, 1.3),
            Self::ReturnBus => (3.2, -2.7),
            Self::Pedestal => (1.8, 1.5),
        }
    }
}

/// Map a track into its stage bay in O(1) via `index_by_id`, folding split multi-out
/// audio strips into their parent instrument bay and splitting left/right guitar rigs.
pub fn cluster_of(
    track: &Track,
    tracks: &[Track],
    index_by_id: &HashMap<u32, usize>,
) -> ClusterKey {
    if let Some(pin) = &track.plugin_input {
        if let Some(&p_idx) = index_by_id.get(&pin.track) {
            let parent = &tracks[p_idx];
            if parent.plugin_input.is_none() {
                return cluster_of(parent, tracks, index_by_id);
            }
        }
    }
    match classify(track) {
        Archetype::DrumKit => ClusterKey::DrumKit,
        Archetype::BassRig => ClusterKey::BassRig,
        Archetype::GuitarRig => {
            if track.pan < -0.15 {
                ClusterKey::GuitarLeft
            } else {
                ClusterKey::GuitarRight
            }
        }
        Archetype::VocalMic => ClusterKey::VocalBooth,
        Archetype::SynthKeys => ClusterKey::SynthRack,
        Archetype::ModularFx => ClusterKey::ModularFx,
        Archetype::ReturnTower => ClusterKey::ReturnBus,
        Archetype::Pedestal => ClusterKey::Pedestal,
    }
}

/// Arrange `total` tracks inside a focused cluster bay in clean semicircular rows.
pub fn focused_bay_arc_slot(index: usize, total: usize) -> (f32, f32) {
    let per_row = 8usize;
    let row = index / per_row;
    let col = index % per_row;
    let in_row = (total.saturating_sub(row * per_row)).min(per_row).max(1);
    let rows = total.div_ceil(per_row).max(1);
    let frac = if in_row == 1 {
        0.0
    } else {
        (col as f32 / (in_row - 1) as f32) * 2.0 - 1.0
    };
    let x = frac * 3.8 * ((in_row as f32) / (per_row as f32)).sqrt().max(0.35);
    let row_t = if rows == 1 {
        0.5
    } else {
        row as f32 / (rows - 1) as f32
    };
    let base_z = 1.9 - row_t * 4.4;
    let arc_z = base_z - frac * frac * 0.45;
    (x.clamp(-4.1, 4.1), arc_z.clamp(-3.2, 2.8))
}

pub struct ClusterBay {
    pub key: ClusterKey,
    pub label: String,
    pub archetype: Archetype,
    pub primary_idx: usize,
    pub track_indices: Vec<usize>,
    pub pos: (f32, f32),
    pub meter: f32,
    pub notes: Vec<u8>,
    pub any_selected: bool,
    pub any_solo: bool,
    pub any_arm: bool,
    pub all_muted: bool,
}

pub fn build_clusters(
    tracks: &[Track],
    tracks_by_id: &HashMap<u32, usize>,
    meters: &HashMap<u32, f32>,
    notes_map: &HashMap<u32, Vec<u8>>,
    selected: Option<u32>,
) -> Vec<ClusterBay> {
    let mut grouped: BTreeMap<ClusterKey, Vec<usize>> = BTreeMap::new();
    for (idx, t) in tracks.iter().enumerate() {
        grouped.entry(cluster_of(t, tracks, tracks_by_id)).or_default().push(idx);
    }

    grouped
        .into_iter()
        .map(|(key, indices)| {
            let primary_idx = indices
                .iter()
                .copied()
                .find(|&i| selected == Some(tracks[i].id))
                .or_else(|| {
                    indices
                        .iter()
                        .copied()
                        .find(|&i| tracks[i].plugin_input.is_none() && !tracks[i].inserts.is_empty())
                })
                .unwrap_or(indices[0]);

            let mut meter = 0.0_f32;
            let mut notes = Vec::new();
            let mut any_selected = false;
            let mut any_solo = false;
            let mut any_arm = false;
            let mut all_muted = true;

            for &i in &indices {
                let t = &tracks[i];
                meter = meter.max(meters.get(&t.id).copied().unwrap_or(0.0));
                if let Some(t_notes) = notes_map.get(&t.id) {
                    for &k in t_notes {
                        if !notes.contains(&k) {
                            notes.push(k);
                        }
                    }
                }
                any_selected |= selected == Some(t.id);
                any_solo |= t.solo;
                any_arm |= t.arm;
                all_muted &= t.mute;
            }
            notes.sort_unstable();

            let label = if indices.len() > 1 {
                format!("{} ({})", key.label(), indices.len())
            } else {
                tracks[primary_idx].name.clone()
            };

            ClusterBay {
                key,
                label,
                archetype: key.archetype(),
                primary_idx,
                track_indices: indices,
                pos: key.default_slot(),
                meter,
                notes,
                any_selected,
                any_solo,
                any_arm,
                all_muted,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Kind, PluginInput};

    #[test]
    fn clusters_collapse_large_session_and_group_multi_out_children() {
        let mut tracks = Vec::new();
        let mut drum_host = Track::new(1, Kind::Midi, "Drums".into());
        drum_host.arm = true;
        tracks.push(drum_host);
        for i in 2..=20 {
            let mut child = Track::new(i, Kind::Audio, format!("Aux {i}"));
            child.plugin_input = Some(PluginInput {
                track: 1,
                insert: 1,
                bus: (i - 1) as u8,
            });
            tracks.push(child);
        }
        for i in 21..=167 {
            let name = match i % 5 {
                0 => format!("Heavy L {i}"),
                1 => format!("Heavy R {i}"),
                2 => format!("Sub Bass {i}"),
                3 => format!("Lead Vox {i}"),
                _ => format!("Synth Pad {i}"),
            };
            let mut t = Track::new(i, Kind::Audio, name);
            if i % 5 == 0 {
                t.pan = -0.8;
            } else if i % 5 == 1 {
                t.pan = 0.8;
            }
            tracks.push(t);
        }
        let mut meters = HashMap::new();
        meters.insert(5, 0.72);
        let mut notes = HashMap::new();
        notes.insert(1, vec![36, 38]);
        let index_by_id: HashMap<u32, usize> =
            tracks.iter().enumerate().map(|(idx, t)| (t.id, idx)).collect();

        let bays = build_clusters(&tracks, &index_by_id, &meters, &notes, Some(1));
        assert!(bays.len() <= 9);
        let drum_bay = bays.iter().find(|b| b.key == ClusterKey::DrumKit).unwrap();
        assert_eq!(drum_bay.track_indices.len(), 20);
        assert!(drum_bay.any_selected);
        assert!(drum_bay.any_arm);
        assert!((drum_bay.meter - 0.72).abs() < 1e-4);
        assert_eq!(drum_bay.notes, vec![36, 38]);
    }

    #[test]
    fn focused_bay_arc_layout_keeps_40_tracks_spaced_within_floor_bounds() {
        let mut pts: Vec<(f32, f32)> = Vec::new();
        for i in 0..40 {
            let (x, z) = focused_bay_arc_slot(i, 40);
            assert!((-4.1..=4.1).contains(&x) && (-3.2..=2.8).contains(&z));
            for &(ox, oz) in &pts {
                let d = ((x - ox).powi(2) + (z - oz).powi(2)).sqrt();
                assert!(d >= 0.7, "arc slot overlap at {i}: {d}");
            }
            pts.push((x, z));
        }
    }
}
