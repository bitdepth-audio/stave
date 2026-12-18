//! A sequenced instrument can feed discrete stereo inputs on audio tracks.
//! A layout change suspends the engine while the existing instrument activates
//! its buses. Its controller, sequencer, editor and loaded samples stay in place.

use std::collections::HashMap;

use super::{lock, request, Op, Shared, Studio, FROZEN};
use crate::session::{Kind, Monitor, ParkedPluginInput, PluginInput, Track};

const DRUMS: [&str; 6] = ["Kick", "Snare", "Hats", "Overheads", "Room", "Toms"];

fn receivers(tracks: &[Track], source: u32, uid: u32) -> Result<Vec<Option<u32>>, String> {
    let mut result = vec![None; DRUMS.len()];
    for track in tracks {
        if let Some(input) = track
            .plugin_input
            .filter(|i| i.track == source && i.insert == uid)
        {
            let slot = result
                .get_mut(usize::from(input.bus))
                .ok_or("The project contains an invalid instrument-output route")?;
            if track.kind != Kind::Audio || slot.replace(track.id).is_some() {
                return Err("More than one track uses the same instrument output".into());
            }
        }
    }
    Ok(result)
}

pub fn setup_drum_outputs(st: &Shared, track: u32, uid: u32) -> Result<Vec<u32>, String> {
    let dir = lock(st).dir.clone();
    request(
        st,
        Op::InstrumentOutputs {
            dir: dir.clone(),
            track,
            uid,
            split: true,
        },
    )?;
    let s = lock(st);
    if s.dir != dir {
        return Err("The project changed after output setup".into());
    }
    receivers(&s.session.tracks, track, uid)?
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "The output assignments changed during setup".into())
}

pub fn restore_stereo_output(st: &Shared, track: u32, uid: u32) -> Result<(), String> {
    let dir = lock(st).dir.clone();
    request(
        st,
        Op::InstrumentOutputs {
            dir,
            track,
            uid,
            split: false,
        },
    )
}

impl Studio {
    pub(super) fn configure_instrument(
        &mut self,
        source: u32,
        uid: u32,
        split: bool,
    ) -> Result<(), String> {
        let si = self
            .session
            .tracks
            .iter()
            .position(|t| t.id == source && t.kind == Kind::Midi)
            .ok_or("Select a MIDI instrument track")?;
        let track = &self.session.tracks[si];
        if track.frozen.is_some() {
            return Err(FROZEN.into());
        }
        let ins = track
            .inserts
            .first()
            .filter(|i| i.uid == uid)
            .ok_or("Select the MIDI track's first instrument insert")?;
        if split && track.inserts.len() > 1 {
            return Err("Move effects after the instrument onto the receiving audio tracks before splitting the outputs".into());
        }
        let count = if split { DRUMS.len() as u8 } else { 1 };
        let layout_change = ins.stereo_outputs != count;
        let assigned = receivers(&self.session.tracks, source, uid)?;
        if !split && !layout_change && assigned.iter().all(Option::is_none) {
            return Ok(());
        }
        if !self.activity.is_idle() {
            return Err("Stop transport and finish recording or rendering before changing instrument outputs".into());
        }

        let block = self
            .rig
            .as_ref()
            .ok_or("Open the audio engine before configuring instrument outputs")?
            .block();
        let host = self
            .plugins
            .get()
            .ok_or("Instrument output setup requires the DAW thread")?;
        let loaded = host
            .plugin_mut(uid)
            .ok_or("The instrument must be loaded before changing its outputs")?;
        if !loaded.control.is_instrument()
            || (split && loaded.labels.output_buses.len() < DRUMS.len())
        {
            return Err("The instrument must expose six stereo VST3 output buses".into());
        }
        if !layout_change && split && assigned.iter().all(Option::is_some) {
            return Ok(());
        }

        let mut planned = self.session.tracks.clone();
        let mut next = self.session.next;
        if split {
            let mut insert_at = si + 1;
            for (bus, slot) in assigned.iter().enumerate() {
                if slot.is_none() {
                    let input = PluginInput {
                        track: source,
                        insert: uid,
                        bus: bus as u8,
                    };
                    if let Some(t) = planned.iter_mut().find(|t| {
                        t.kind == Kind::Audio
                            && t.plugin_input.is_none()
                            && t.parked_plugin_input.is_some_and(|p| p.input == input)
                    }) {
                        t.monitor = t.parked_plugin_input.take().unwrap().monitor;
                        t.plugin_input = Some(input);
                        continue;
                    }
                    let mut t = Track::new(next, Kind::Audio, DRUMS[bus].into());
                    next = next.checked_add(1).ok_or("No track IDs remain")?;
                    t.plugin_input = Some(input);
                    // Into the instrument's group, beside it.
                    (t.group, t.prior_output) =
                        (planned[si].group, planned[si].prior_output.clone());
                    planned.insert(insert_at, t);
                    insert_at += 1;
                }
            }
        } else {
            for t in &mut planned {
                if let Some(input) = t
                    .plugin_input
                    .filter(|p| p.track == source && p.insert == uid)
                {
                    let parked = ParkedPluginInput {
                        input,
                        monitor: t.monitor,
                    };
                    t.disconnect_plugin_input();
                    t.parked_plugin_input = Some(parked);
                }
            }
        }

        if layout_change {
            let current = &mut self.session.tracks[si].inserts[0];
            if !loaded.capture(current) || current.state.is_empty() {
                return Err("Could not capture the instrument's current kit before changing its output layout".into());
            }
            let target = &mut planned[si].inserts[0];
            target.clone_from(current);
            target.stereo_outputs = count;
        }
        self.submit_output_layout(&planned)?;
        self.checkpoint_with(
            if split {
                "Set up instrument outputs"
            } else {
                "Restore stereo instrument"
            },
            None,
            super::history::RestorePolicy::OutputLayout,
        );
        self.session.tracks = planned;
        self.session.next = next;
        let live_mpe = self.live_mpe();
        let host = self.plugins.get().unwrap();
        host.publish_notes(
            &self.session.tracks,
            self.session.transport.tempo,
            block.0,
            live_mpe,
        );
        self.push_faders();
        self.publish();
        self.save();
        Ok(())
    }

    /// Called only for a stopped routing operation, including its undo and redo.
    /// A lent engine is absent from the stream, so neither its processor nor its
    /// worker tasks can touch the instrument during VST3 bus negotiation.
    pub(super) fn submit_output_layout(&mut self, planned: &[Track]) -> Result<(), String> {
        if !self.activity.is_idle() {
            return Err("Stop transport before changing instrument outputs".into());
        }
        let io = self.io();
        let rig = self.rig.as_mut().ok_or("The audio engine is unavailable")?;
        let host = self
            .plugins
            .get()
            .ok_or("Instrument output setup requires the DAW thread")?;
        let engine = rig.lend()?;
        let mut changed = Vec::new();
        let result = (|| {
            for ins in planned
                .iter()
                .filter(|t| t.kind == Kind::Midi)
                .filter_map(|t| t.inserts.first())
            {
                let Some(p) = host.plugin_mut(ins.uid) else {
                    continue;
                };
                if p.stereo_outputs != ins.stereo_outputs {
                    let previous = p.stereo_outputs;
                    // SAFETY: the control stays on its owner thread and the engine is
                    // exclusively held above until both the plugin and its graph agree.
                    unsafe {
                        p.control
                            .reconfigure_stereo_outputs(usize::from(ins.stereo_outputs))
                    }?;
                    p.stereo_outputs = ins.stereo_outputs;
                    changed.push((ins.uid, previous));
                }
            }
            rig.rebuild(
                planned,
                self.session.main_db,
                &self.session.transport,
                &self.media,
                &io,
                &mut HashMap::new(),
                None,
            )
        })();
        let mut result = result;
        if result.is_err() {
            for (uid, previous) in changed.into_iter().rev() {
                let p = host.plugin_mut(uid).unwrap();
                // SAFETY: the audio engine is still exclusively lent here.
                match unsafe { p.control.reconfigure_stereo_outputs(usize::from(previous)) } {
                    Ok(()) => p.stereo_outputs = previous,
                    Err(e) => {
                        result = Err(format!(
                            "Could not restore the previous plugin output layout: {e}"
                        ))
                    }
                }
            }
        }
        rig.restore(engine);
        result
    }

    fn input_track(&self, target: u32) -> Result<usize, String> {
        if self.activity.blocks_edit() {
            return Err("Finish recording or rendering before changing track inputs".into());
        }
        let index = self
            .session
            .tracks
            .iter()
            .position(|t| t.id == target && t.kind == Kind::Audio)
            .ok_or("Select an audio track")?;
        if self.session.tracks[index].frozen.is_some() {
            return Err(FROZEN.into());
        }
        Ok(index)
    }
}

pub fn set_plugin_input(
    st: &Shared,
    target: u32,
    input: Option<PluginInput>,
) -> Result<(), String> {
    let mut s = lock(st);
    let ti = s.input_track(target)?;
    if s.session.tracks[ti].plugin_input == input
        && s.session.tracks[ti].parked_plugin_input.is_none()
    {
        return Ok(());
    }
    if let Some(p) = input {
        let source = s
            .session
            .tracks
            .iter()
            .find(|t| t.id == p.track)
            .and_then(Track::split_instrument);
        if !source.is_some_and(|ins| ins.uid == p.insert && p.bus < ins.stereo_outputs) {
            return Err("The selected instrument output is unavailable".into());
        }
        if s.session
            .tracks
            .iter()
            .any(|t| t.id != target && t.plugin_input == input)
        {
            return Err(
                "This output is already assigned; clear the other track's input first".into(),
            );
        }
    }
    s.checkpoint("Set instrument input", None);
    if input.is_some() {
        s.session.tracks[ti].input = None;
        s.session.tracks[ti].parked_plugin_input = None;
        s.session.tracks[ti].plugin_input = input;
        if s.session.tracks[ti].monitor == Monitor::Off {
            s.session.tracks[ti].monitor = Monitor::Auto;
        }
    } else {
        s.session.tracks[ti].disconnect_plugin_input();
    }
    s.rebuild();
    s.push_faders();
    s.save();
    Ok(())
}

pub fn set_hardware_input(st: &Shared, target: u32, port: Option<String>) -> Result<(), String> {
    let mut s = lock(st);
    let ti = s.input_track(target)?;
    if s.session.tracks[ti].plugin_input.is_none()
        && s.session.tracks[ti].parked_plugin_input.is_none()
        && s.session.tracks[ti].input == port
    {
        return Ok(());
    }
    s.checkpoint("Set hardware input", None);
    let track = &mut s.session.tracks[ti];
    track.plugin_input = None;
    track.parked_plugin_input = None;
    track.input = port;
    s.rebuild();
    s.push_faders();
    s.save();
    Ok(())
}
