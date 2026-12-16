//! The device's I/O setup (named ports, Main's outputs) and the
//! connection scan that finds what is plugged in: inputs with signal or
//! noise on them, and outboard loops (an output that comes back on an
//! input, with its round trip).

use std::sync::atomic::Ordering::Relaxed;

use serde::Serialize;

use super::{Shared, Studio};
use crate::prefs::{IoSetup, Port};
use crate::session::HwInsert;
use crate::session::Kind;

/// An input above this (dBFS, mean level) has something powered on it.
const LIVE_FLOOR: f32 = -95.0;
/// A tone heard this far above an input's floor is a connection.
const HEARD_ABOVE: f32 = 20.0;

#[derive(Serialize, Clone, Debug)]
pub struct ScanInput {
    pub channel: usize,
    pub name: String,
    pub floor_db: f32,
    /// Something is connected and powered (noise or signal above an empty input).
    pub live: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct ScanLoop {
    /// The output pair the tone went out of, and the input that heard it.
    pub outputs: [usize; 2],
    pub output_names: [String; 2],
    pub input: usize,
    pub input_name: String,
    pub level_db: f32,
    /// Round trip, frames.
    pub latency: Option<u32>,
}

/// What a connection scan found so far.
#[derive(Serialize, Clone, Debug, Default)]
pub struct ScanSummary {
    pub running: bool,
    pub done_pairs: u32,
    pub total_pairs: u32,
    pub inputs: Vec<ScanInput>,
    pub loops: Vec<ScanLoop>,
}

impl Studio {
    /// The running device's I/O setup (this Mac's saved one, or a start
    /// from the driver's channel names).
    pub(super) fn io(&self) -> IoSetup {
        let Some(rig) = &self.rig else {
            return IoSetup::default();
        };
        let st = rig.status();
        self.prefs
            .io
            .get(&st.output)
            .cloned()
            .unwrap_or_else(|| IoSetup::from_channels(&st.input_names, &st.output_names))
    }

    /// Read the running scan into a summary; when it is done, take it out
    /// of the engine.
    pub(super) fn poll_scan(&mut self) {
        let Some(rig) = &self.rig else { return };
        let Some(r) = rig.scan().cloned() else { return };
        let st = rig.status();
        let name = |names: &[String], c: usize| {
            names
                .get(c)
                .cloned()
                .unwrap_or_else(|| format!("{}", c + 1))
        };
        let done = r.progress.load(Relaxed);
        let finished = r.done.load(Relaxed);
        let inputs: Vec<ScanInput> = (0..r.inputs)
            .map(|c| ScanInput {
                channel: c,
                name: name(&st.input_names, c),
                floor_db: r.floor_db(c),
                live: done > 0 && r.floor_db(c) > LIVE_FLOOR,
            })
            .collect();
        let mut loops = Vec::new();
        for (k, pair) in r.pairs.iter().enumerate().take(done as usize) {
            for c in 0..r.inputs {
                let level = r.heard_db(k, c);
                if level > r.floor_db(c) + HEARD_ABOVE {
                    loops.push(ScanLoop {
                        outputs: *pair,
                        output_names: [
                            name(&st.output_names, pair[0]),
                            name(&st.output_names, pair[1]),
                        ],
                        input: c,
                        input_name: name(&st.input_names, c),
                        level_db: level,
                        latency: r.delay(k, c),
                    });
                }
            }
        }
        self.scan = Some(ScanSummary {
            running: !finished,
            done_pairs: done,
            total_pairs: r.pairs.len() as u32,
            inputs,
            loops,
        });
        if finished {
            if let Some(rig) = self.rig.as_mut() {
                rig.end_scan();
            }
            self.rebuild();
            if self.prefs.setup_pending {
                self.apply_setup();
            }
        }
    }

    /// Start a connection scan: quiet test tones on each pair of line
    /// outputs (never Main), listening on every input.
    fn begin_scan(&mut self) -> Result<(), String> {
        if !self.activity.is_idle() {
            return Err("stop playback before scanning connections".into());
        }
        let io = self.io();
        let rig = self.rig.as_mut().ok_or("no audio device")?;
        let names = rig.status().output_names.clone();
        let n = rig.status().output_channels;
        // The device's line outputs if it names them, else every output; Main's are left alone.
        let lines: Vec<usize> = (0..n)
            .filter(|c| {
                names
                    .get(*c)
                    .is_some_and(|x| x.to_uppercase().starts_with("LINE"))
            })
            .collect();
        let pool: Vec<usize> = if lines.is_empty() {
            (0..n).collect()
        } else {
            lines
        };
        let pool: Vec<usize> = pool.into_iter().filter(|c| !io.main.contains(c)).collect();
        let pairs: Vec<[usize; 2]> = pool
            .chunks(2)
            .map(|p| [p[0], *p.get(1).unwrap_or(&p[0])])
            .collect();
        if pairs.is_empty() {
            return Err("this device has no outputs to test besides Main".into());
        }
        rig.begin_scan(pairs);
        self.rebuild();
        self.poll_scan();
        self.notify();
        Ok(())
    }

    /// First-run setup, part one: scan (part two runs when it finishes).
    pub(super) fn begin_setup_scan(&mut self) -> Result<(), String> {
        self.begin_scan()
    }

    /// First-run setup, part two, from the scan: a port and an audio track
    /// for every live input pair not in a port yet (synths straight into
    /// the interface), a track for every port already named, and the first
    /// outboard loop as hardware FX on the first return ("Eventide"),
    /// compensated by its measured round trip.
    fn apply_setup(&mut self) {
        let Some(scan) = self.scan.clone() else {
            return;
        };
        let Some(rig) = &self.rig else { return };
        let (device, in_names) = (
            rig.status().output.clone(),
            rig.status().input_names.clone(),
        );
        let mut io = self.io();
        let used: Vec<usize> = io.inputs.iter().flat_map(|p| p.channels.clone()).collect();
        // Outboard loop: its send and return pair.
        let lp = scan.loops.first().cloned();
        let ret_pair = lp.as_ref().map(|l| l.input - l.input % 2);
        if let Some(l) = &lp {
            let first = ret_pair.unwrap_or(l.input);
            io.outputs.retain(|p| p.name != "Eventide Send");
            io.inputs.retain(|p| p.name != "Eventide Return");
            io.outputs.push(Port {
                name: "Eventide Send".into(),
                channels: l.outputs.to_vec(),
            });
            io.inputs.push(Port {
                name: "Eventide Return".into(),
                channels: vec![first, first + 1],
            });
        }
        // Live pairs of physical inputs (the driver's MIC/LINE/ADAT/S/PDIF channels).
        let physical = |c: usize| {
            in_names.get(c).is_some_and(|n| {
                ["MIC", "LINE", "ADAT", "S/PDIF"]
                    .iter()
                    .any(|k| n.to_uppercase().starts_with(k))
            })
        };
        let live: Vec<usize> = scan
            .inputs
            .iter()
            .filter(|i| i.live && physical(i.channel))
            .map(|i| i.channel)
            .collect();
        let mut synth = 0;
        for c in (0..in_names.len()).step_by(2) {
            if Some(c) == ret_pair {
                continue;
            }
            // The pair's free channels: stereo if both are, mono if one (its neighbour is taken).
            let free: Vec<usize> = [c, c + 1]
                .into_iter()
                .filter(|x| *x < in_names.len() && !used.contains(x))
                .collect();
            if !free.iter().any(|x| live.contains(x)) {
                continue;
            }
            synth += 1;
            io.inputs.push(Port {
                name: format!(
                    "Synth {synth} ({})",
                    in_names.get(free[0]).cloned().unwrap_or_default()
                ),
                channels: free,
            });
        }
        // A track for every input port without one (not the outboard return).
        for p in io.inputs.clone() {
            if p.name == "Eventide Return"
                || self
                    .session
                    .tracks
                    .iter()
                    .any(|t| t.input.as_deref() == Some(&p.name))
            {
                continue;
            }
            let id = self.add(Kind::Audio);
            if let Some(t) = self.session.tracks.iter_mut().find(|t| t.id == id) {
                t.name = p.name.split(" (").next().unwrap_or(&p.name).to_string();
                t.input = Some(p.name.clone());
                t.arm = false;
            }
        }
        if let (Some(l), Some(ret)) = (&lp, self.session.tracks.iter_mut().find(|t| t.is_return()))
        {
            ret.name = "Eventide".into();
            ret.insert = Some(HwInsert {
                send: "Eventide Send".into(),
                ret: "Eventide Return".into(),
                latency: l.latency.unwrap_or(0),
            });
        }
        self.prefs.io.insert(device, io);
        self.prefs.setup_pending = false;
        if let Err(e) = self.prefs.save() {
            self.notices.fail(super::notice::Domain::Device, e);
        }
        self.save();
        self.rebuild();
        self.push_faders();
    }
}

/// Replace this device's I/O setup (saved for this Mac).
pub fn set_io(st: &Shared, io: IoSetup) -> Result<(), String> {
    let mut s = crate::studio::lock(st);
    let device = s
        .rig
        .as_ref()
        .map(|r| r.status().output.clone())
        .ok_or("no audio device")?;
    s.prefs.io.insert(device, io);
    s.prefs.save()?;
    s.notify();
    s.rebuild();
    Ok(())
}

/// Start a connection scan (see `Studio::begin_scan`).
pub fn start_scan(st: &Shared) -> Result<(), String> {
    crate::studio::lock(st).begin_scan()
}

/// Patch outboard gear into a track (`None` takes it out).
pub fn set_insert(st: &Shared, track: u32, insert: Option<HwInsert>) -> Result<(), String> {
    super::edit_track(st, track, |t| t.insert = insert)
}

/// From the last scan: put the first outboard loop it found on return
/// track `track` as a hardware insert (naming its ports), compensated by
/// the measured round trip.
pub fn insert_from_scan(st: &Shared, track: u32, name: &str) -> Result<(), String> {
    let (io, lp) = {
        let s = crate::studio::lock(st);
        let lp = s
            .scan
            .as_ref()
            .and_then(|r| r.loops.first().cloned())
            .ok_or("the last scan found no outboard loop")?;
        (s.io(), lp)
    };
    let mut io = io;
    let send = format!("{name} Send");
    let ret = format!("{name} Return");
    // The return is the loop's input and its neighbour (a stereo pair).
    let first = lp.input - lp.input % 2;
    io.outputs.retain(|p| p.name != send);
    io.inputs.retain(|p| p.name != ret);
    io.outputs.push(crate::prefs::Port {
        name: send.clone(),
        channels: lp.outputs.to_vec(),
    });
    io.inputs.push(crate::prefs::Port {
        name: ret.clone(),
        channels: vec![first, first + 1],
    });
    set_io(st, io)?;
    set_insert(
        st,
        track,
        Some(HwInsert {
            send,
            ret,
            latency: lp.latency.unwrap_or(0),
        }),
    )
}
