//! MIDI sources as the studio knows them: which are connected (from the
//! delivery thread), their settings (`prefs::Midi`: on/off, forced MPE)
//! and each MIDI track's input.

use super::{lock, Shared, Studio};
use crate::midi_prefs::Device;

/// A connected source: its id and name, and what its decoder reports
/// (`bitdepth_midi::SourceStatus`, copied here so the studio builds
/// where there is no MIDI input: the web).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiSource {
    pub id: u32,
    pub name: String,
    /// Member channels of its MPE zones (0: none, plain MIDI).
    pub lower_zone: u8,
    pub upper_zone: u8,
    /// Whether its lower zone is forced (the settings' MPE switch).
    pub forced: bool,
    /// What could not be read from it, counted.
    pub unsupported: u64,
}

impl Studio {
    /// Source `id`'s name, if it is connected.
    pub(super) fn midi_source_name(&self, id: u32) -> Option<&str> {
        self.midi_sources
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.name.as_str())
    }

    /// Whether a connected controller plays MPE (it has a zone): then
    /// MIDI-only instruments are sent MPE, so its notes keep their own
    /// pitch, timbre and pressure.
    pub(super) fn live_mpe(&self) -> bool {
        self.midi_sources
            .iter()
            .any(|m| m.lower_zone > 0 || m.upper_zone > 0)
    }

    /// Whether source `id` plays (an unknown source does, as sent).
    pub(super) fn midi_source_enabled(&self, id: u32) -> bool {
        self.midi_source_name(id)
            .is_none_or(|n| self.prefs.midi.device(n).enabled)
    }
}

/// The connected sources (the delivery thread reports them).
pub fn set_midi_sources(st: &Shared, sources: Vec<MidiSource>) {
    let mut s = lock(st);
    if s.midi_sources != sources {
        let was = s.live_mpe();
        s.midi_sources = sources;
        if s.live_mpe() != was {
            // Instruments switch to (or from) MPE with the part.
            s.rebuild();
        }
        s.notify();
    }
}

/// Every connected source's forced MPE zone size (0: follow the
/// controller), for the delivery thread to apply.
pub fn midi_mpe(st: &Shared) -> Vec<(u32, u8)> {
    let s = lock(st);
    s.midi_sources
        .iter()
        .map(|m| {
            (
                m.id,
                if s.prefs.midi.device(&m.name).mpe {
                    15
                } else {
                    0
                },
            )
        })
        .collect()
}

/// Set source `name`'s settings, saved with the app's settings.
pub fn set_midi_device(st: &Shared, name: &str, device: Device) -> Result<(), String> {
    let mut s = lock(st);
    if device == Device::default() {
        s.prefs.midi.devices.remove(name);
    } else {
        s.prefs.midi.devices.insert(name.to_string(), device);
    }
    s.prefs.save()?;
    s.notify();
    Ok(())
}

/// MIDI track `track` takes source `name` (`None`: every source); an
/// undo step.
pub fn set_midi_input(st: &Shared, track: u32, name: Option<String>) -> Result<(), String> {
    let kind = lock(st)
        .session
        .tracks
        .iter()
        .find(|t| t.id == track)
        .map(|t| t.kind)
        .ok_or_else(|| format!("no track {track}"))?;
    if kind != crate::session::Kind::Midi {
        return Err(format!("track {track} is not a MIDI track"));
    }
    super::edit_track(st, track, |t| t.midi_input = name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_controller_with_a_zone_makes_instruments_mpe() {
        let mut s = Studio::empty(std::env::temp_dir());
        let source = |lower_zone| MidiSource {
            id: 3,
            name: "Seaboard".into(),
            lower_zone,
            ..Default::default()
        };
        s.midi_sources = vec![source(0)];
        assert!(!s.live_mpe());
        s.midi_sources = vec![source(15)];
        assert!(s.live_mpe());
    }
}
