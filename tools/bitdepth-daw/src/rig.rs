//! The running audio side of the studio: the device and its engine, the
//! clips loaded for playback, the meters, the playhead, and the take being
//! recorded. The studio describes the session; the rig turns it into an
//! engine graph and moves the transport.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use bitdepth_engine::automation::LaneWriter;
use bitdepth_engine::{
    ring, DiskWriter, EngineHandle, Event, EventKind, Fault, NodeId, PeakMeter, RecordStats,
    RecordTap, SpaceGuard, TakeFile, TakeOptions, TakeSink, TakeStop, TransportCommand,
};

use crate::automation::Param;
use crate::device::{Device, DeviceStatus};
use crate::graph::{self, input_channels, Build};
use crate::media::Library;
use crate::prefs::{DeviceChoice, IoSetup};
use crate::processors::ScanReport;
use crate::processors::{Fader, Metronome};
use crate::recording::space::{self, Budget};
use crate::session::{Kind, Track};

/// A finished take: (track, clip file) per recorded track, how late its audio
/// is (seconds), and the samples dropped (0 unless the disk fell behind).
pub struct Finished {
    pub files: Vec<(u32, String)>,
    pub late: f64,
    pub dropped: u64,
    /// Why the take stopped on its own (a failed write, a nearly full
    /// disk), if it did: its files hold what was written until then.
    pub stopped: Option<TakeStop>,
    /// Files whose header could not be finished at the end, and why (each
    /// still reads as far as its last checkpoint).
    pub unfinished: Vec<String>,
}

/// A take off the graph, its last blocks on their way to the writer.
pub struct PendingTake {
    late: f64,
    writer: DiskWriter,
    files: Vec<(u32, String)>,
    stats: Arc<RecordStats>,
}

impl PendingTake {
    /// Finish the take: (track, clip file) for each recorded track, how
    /// late its audio is (seconds; the clip skips that much), the samples
    /// dropped (0 unless the disk fell behind), and whether it stopped on
    /// its own.
    pub fn finish(self) -> Result<Finished, String> {
        let dropped = self.stats.dropped.load(Relaxed);
        let end = self.writer.finish()?;
        Ok(Finished {
            files: self.files,
            late: self.late,
            dropped,
            stopped: end.stopped,
            unfinished: end
                .unfinished
                .iter()
                .map(|(path, e)| format!("{}: {e}", path.display()))
                .collect(),
        })
    }
}

/// Reads the bytes free on the disk holding a folder (`None`: it would not say).
pub type FreeSpace = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;
/// Opens a take file.
pub type OpenTake = Arc<dyn Fn(&Path) -> std::io::Result<Box<dyn TakeSink>> + Send + Sync>;

/// What a take needs of the machine (tests put their own in).
pub struct TakeEnv {
    pub free: FreeSpace,
    /// `None`: a plain file.
    pub open: Option<OpenTake>,
}

impl Default for TakeEnv {
    fn default() -> Self {
        TakeEnv {
            free: Arc::new(space::free),
            open: None,
        }
    }
}

/// A take in progress: the files being written and their taps.
struct Take {
    number: u32,
    /// How late the take's audio is against the timeline (seconds): what the
    /// player heard was the playback path's delay plus the output latency
    /// late, and their playing took the input latency to arrive.
    late: f64,
    writer: DiskWriter,
    files: Vec<(u32, String)>,
    taps: HashMap<u32, RecordTap>,
    stats: Arc<RecordStats>,
}

/// Trouble in the engine that the user is told of (see `Rig::engine_trouble`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineTrouble {
    /// A processor panicked: the engine is silent until it leaves the graph.
    Crashed(Fault),
    /// A node's output (or the sum of its inputs) was not a number, and
    /// was played as silence for that block.
    NotANumber(NodeId),
    /// The device's input was not a number, and was taken as silence for
    /// that block.
    InputNotANumber,
}

impl EngineTrouble {
    /// The trouble in the session's words: the insert or track the node is of.
    pub fn text(self, tracks: &[Track]) -> String {
        let owner = |id: NodeId| {
            let insert = tracks.iter().find_map(|t| {
                let i = t.inserts.iter().find(|i| graph::plugin(i.uid) == id)?;
                Some(format!("{} on {}", i.name, t.name))
            });
            let track = || tracks.iter().find(|t| t.id == graph::track_of(id));
            insert.or_else(|| track().map(|t| t.name.clone()))
        };
        match self {
            Self::Crashed(Fault::Node(id)) => {
                match owner(id) {
                    Some(owner) => {
                        format!("{owner} crashed, so the sound is off: remove it to bring the sound back")
                    }
                    None => "a part of the session crashed, so the sound is off".to_string(),
                }
            }
            Self::Crashed(Fault::Engine) => {
                "the audio engine hit an error, so the sound is off until the session changes"
                    .to_string()
            }
            Self::InputNotANumber => {
                "the audio input sent a signal that is not a number, so it was silenced for a moment"
                    .to_string()
            }
            Self::NotANumber(id) => format!(
                "{} put out a signal that is not a number, so it was silenced for a moment",
                owner(id).unwrap_or_else(|| "a part of the session".to_string())
            ),
        }
    }
}

/// Plugins reporting more latency than this (frames) leave the path of live
/// monitoring while low-latency monitoring is on (lookahead EQs, linear-phase
/// splitters); small latencies (oversampling, a few ms) stay.
pub const LOW_LATENCY_LIMIT: u32 = 256;

pub struct Rig {
    /// What each fader and send node was last set to (see `set_fader`).
    faders: HashMap<NodeId, (f32, f32, f32)>,
    /// Low-latency monitoring: while a track monitors its live input, plugins
    /// with more than [`LOW_LATENCY_LIMIT`] of latency on that track and on
    /// every return leave the path (they come back when monitoring stops).
    pub low_latency: bool,
    pub master: crate::channel_strip::Master,
    pub tuner: Option<(
        crate::channel_strip::ChannelTarget,
        Arc<crate::channel_strip::PitchFeed>,
    )>,
    device: Device,
    handle: EngineHandle,
    running: HashSet<NodeId>,
    ids: graph::Ids,
    meters: HashMap<NodeId, Arc<PeakMeter>>,
    lanes: HashMap<(NodeId, u8), LaneWriter>,
    strips: HashMap<NodeId, crate::channel_strip::StripControl>,
    /// A connection scan in progress.
    scan: Option<Arc<ScanReport>>,
    take: Option<Take>,
    takes: u32,
    pub take_env: TakeEnv,
    /// The playback path's delay at the output (samples), from the last graph.
    output_latency: u32,
    /// The transport is running (set by play, cleared by stop).
    playing: bool,
    /// A hardware capture: its processor until it joins the graph, then
    /// its result (the recording comes back through it).
    probe: Option<crate::processors::Probe>,
    capture: Option<crate::processors::ProbeResult>,
    /// The engine fault and the non-finite block counts the user has been
    /// told of (see `engine_trouble`).
    fault_told: Option<Fault>,
    non_finite_told: HashMap<NodeId, u32>,
    non_finite_inputs_told: u64,
}

impl Rig {
    pub fn open(choice: &DeviceChoice) -> Result<Rig, String> {
        let (device, handle) = Device::open(choice)?;
        Ok(Self::new(device, handle))
    }

    #[cfg(test)]
    pub fn without_stream() -> Result<Rig, String> {
        let (device, handle) = Device::without_stream()?;
        Ok(Self::new(device, handle))
    }

    fn new(device: Device, handle: EngineHandle) -> Rig {
        Rig {
            faders: HashMap::new(),
            low_latency: true,
            device,
            handle,
            running: HashSet::new(),
            ids: graph::Ids::default(),
            master: Default::default(),
            tuner: None,
            meters: HashMap::new(),
            lanes: HashMap::new(),
            strips: HashMap::new(),
            scan: None,
            take: None,
            takes: 0,
            take_env: TakeEnv::default(),
            output_latency: 0,
            playing: false,
            probe: None,
            capture: None,
            fault_told: None,
            non_finite_told: HashMap::new(),
            non_finite_inputs_told: 0,
        }
    }

    /// Replace the graph with one node, `id`, run by `processor`: what a
    /// test of a broken processor plays.
    #[cfg(test)]
    pub fn play_only(&mut self, id: NodeId, processor: impl bitdepth_engine::Processor + 'static) {
        let mut g = bitdepth_engine::GraphDesc::new();
        g.add(id, 0, 1, processor).set_output(id);
        self.handle.submit(g).unwrap();
    }

    /// The engine's trouble the user has not been told of yet, one at a
    /// time: a processor that crashed, then the device's input and each
    /// node whose count of blocks that were not a number has moved.
    pub fn engine_trouble(&mut self) -> Option<EngineTrouble> {
        let fault = self.handle.fault();
        if std::mem::replace(&mut self.fault_told, fault) != fault {
            if let Some(fault) = fault {
                return Some(EngineTrouble::Crashed(fault));
            }
        }
        let inputs = self.handle.stats().non_finite_inputs;
        if std::mem::replace(&mut self.non_finite_inputs_told, inputs) != inputs {
            return Some(EngineTrouble::InputNotANumber);
        }
        let told = &self.non_finite_told;
        let (id, blocks) = self
            .handle
            .layout()
            .non_finite()
            .filter(|(id, blocks)| told.get(id) != Some(blocks))
            .min_by_key(|(id, _)| id.0)?;
        self.non_finite_told.insert(id, blocks);
        Some(EngineTrouble::NotANumber(id))
    }

    /// The engine's block size and rate, which plugins open at.
    pub fn block(&self) -> (f64, usize) {
        (
            self.device.status.sample_rate,
            self.device.status.buffer_frames as usize,
        )
    }

    /// Publish the beat-based harmony track as frame-sorted engine context.
    /// Rebuild this on tempo changes with the clip lanes, never on the audio
    /// thread. A refused queue write is returned to the caller for reporting.
    pub fn publish_harmony(
        &mut self,
        harmony: &crate::harmony::Harmony,
        tempo_bpm: f64,
    ) -> Result<(), String> {
        let rate = self.device.status.sample_rate;
        let lane = harmony_lane(harmony, tempo_bpm, rate);
        self.handle
            .harmony(lane)
            .then_some(())
            .ok_or_else(|| "the engine harmony queue is full or the lane is unsorted".into())
    }

    pub fn status(&self) -> &DeviceStatus {
        &self.device.status
    }

    /// Move to other devices, keeping the engine, its graph and every processor.
    pub fn switch(&mut self, choice: &DeviceChoice) -> Result<(), String> {
        self.device.switch(choice)
    }

    /// Follow unplugs, default-device and rate changes; true when the
    /// running device changed.
    pub fn poll(&mut self) -> bool {
        self.device.poll()
    }

    pub fn overloads(&self) -> u64 {
        self.device.overloads()
    }

    /// The engine's per-block load (callback time / block period) since the last reset.
    pub fn load(&self) -> bitdepth_engine::UtilStats {
        self.handle.stats()
    }

    /// Smoothed real-time DSP load (callback wall time / block period).
    pub fn dsp_load(&self) -> f64 {
        self.handle.dsp_load()
    }

    /// Start the load statistics afresh.
    pub fn reset_load(&self) {
        self.handle.reset_stats();
    }

    pub fn set_tuner(&mut self, target: Option<crate::channel_strip::ChannelTarget>) {
        if self.tuner.as_ref().map(|(id, _)| *id) != target {
            self.tuner = target.map(|id| (id, Arc::new(crate::channel_strip::PitchFeed::new())));
        }
    }

    pub fn set_strip_settings(
        &mut self,
        target: crate::channel_strip::ChannelTarget,
        s: crate::channel_strip::Settings,
    ) -> bool {
        let id = crate::graph::strip_node(target);
        let Some(ctrl) = self.strips.get_mut(&id) else {
            return false;
        };
        ctrl.set(s);
        true
    }

    /// The inserts low-latency monitoring leaves out: those over
    /// [`LOW_LATENCY_LIMIT`] on tracks monitoring their live input and on
    /// every return (the input reaches the mix through them), and only while
    /// some track monitors.
    fn latent_in_monitoring(&self, tracks: &[Track], playback: bool) -> HashSet<u32> {
        latent_in_monitoring(tracks, playback, |uid| self.plugin_latency(uid))
    }

    /// Recompile the graph for `tracks`; running processors are kept.
    /// With `taps`, it is an offline render's graph (see `export`).
    #[allow(clippy::too_many_arguments)]
    pub fn rebuild(
        &mut self,
        tracks: &[Track],
        main_db: f32,
        t: &crate::session::Transport,
        media: &Library,
        io: &IoSetup,
        plugins: &mut HashMap<u32, Box<dyn bitdepth_engine::Processor>>,
        taps: Option<&mut crate::export::Taps>,
    ) -> Result<(), String> {
        let st = &self.device.status;
        // The reported round trip (input + output latency), for inserts with no measured one.
        let round_trip =
            ((st.latency_ms.0 + st.latency_ms.1) / 1000.0 * st.sample_rate).round() as u32;
        let playback = self.playing && self.take.is_none();
        let skip = if self.low_latency && taps.is_none() {
            self.latent_in_monitoring(tracks, playback)
        } else {
            HashSet::new()
        };
        let desc = Build {
            skip: &skip,
            tracks,
            main_db,
            input_channels: st.input_channels,
            output_channels: st.output_channels,
            io,
            round_trip,
            scan: self.scan.clone(),
            probing: self.probing(),
            probe: self.probe.take(),
            plugins,
            sample_rate: st.sample_rate,
            metronome: (t.metronome, t.num, t.den),
            media,
            tempo: t.tempo,
            playback,
            take: self.take.as_mut().map(|t| (t.number, &mut t.taps)),
            running: &self.running,
            ids: &mut self.ids,
            meters: &mut self.meters,
            lanes: &mut self.lanes,
            strips: (taps.is_none()).then_some(&mut self.strips),
            taps,
        }
        .graph_with_strip(self.master, self.tuner.clone());
        let ids: HashSet<NodeId> = desc.nodes.iter().map(|n| n.id).collect();
        let report = self
            .handle
            .submit(desc)
            .map_err(|e| format!("could not update the engine: {e:?}"))?;
        self.output_latency = report.output_latency;
        self.meters.retain(|id, _| ids.contains(id));
        self.lanes.retain(|(id, _), _| ids.contains(id));
        self.strips.retain(|id, _| ids.contains(id));
        self.ids.retain(&ids);
        self.faders.retain(|id, _| ids.contains(id));
        self.running = ids;
        self.publish(tracks);
        Ok(())
    }

    /// Hand every track's envelopes to the engine (each replaces its lane
    /// whole, lock-free; an envelope that does not play deactivates it).
    pub fn publish(&mut self, tracks: &[Track]) {
        let returns: Vec<u32> = tracks
            .iter()
            .filter(|t| t.is_return())
            .map(|t| t.id)
            .collect();
        for t in tracks {
            let mut slots = vec![
                ((graph::fader(t.id), 0), Param::Volume),
                ((graph::fader(t.id), 1), Param::Pan),
            ];
            slots.extend(
                returns
                    .iter()
                    .filter_map(|r| Some(((self.ids.send(t.id, *r)?, 0), Param::Send(*r)))),
            );
            for (key, param) in slots {
                let Some(w) = self.lanes.get_mut(&key) else {
                    continue;
                };
                match t.envelope(param) {
                    Some(e) => {
                        // Envelopes are tidied and capped on every edit, so publish cannot refuse them.
                        let _ = w.publish(&e.engine_points());
                        w.set_active(e.plays());
                    }
                    None => w.set_active(false),
                }
            }
        }
    }

    /// Take the engine from the device for an offline render (the device
    /// plays silence meanwhile).
    pub fn lend(&mut self) -> Result<Box<bitdepth_engine::AudioEngine>, String> {
        self.device.lend()
    }

    /// Give the engine back to the device.
    pub fn restore(&mut self, engine: Box<bitdepth_engine::AudioEngine>) {
        self.device.restore(engine);
    }

    /// Insert `uid`'s own reported latency, frames, while its plugin is
    /// in the engine (a bypassed insert still reports it; an unloaded one
    /// does not).
    pub fn plugin_latency(&self, uid: u32) -> Option<u32> {
        self.handle.layout().latency(graph::plugin(uid))
    }

    /// How many frames node `id`'s output lags the timeline (its PDC latency).
    pub fn arrival(&self, id: NodeId) -> u32 {
        self.handle.layout().arrival(id).unwrap_or(0)
    }

    pub fn play(&mut self) {
        self.playing = true;
        self.handle.transport(TransportCommand::Play);
    }

    /// Stop and return to `at` seconds.
    pub fn stop(&mut self, at: f64) {
        self.playing = false;
        self.handle.transport(TransportCommand::Stop);
        self.locate(at);
    }

    /// Loop between two song times (seconds), or not at all.
    pub fn set_loop(&mut self, region: Option<(f64, f64)>) {
        let rate = self.device.status.sample_rate;
        let at = |s: f64| (s.max(0.0) * rate).round() as u64;
        self.handle
            .transport(TransportCommand::Loop(region.map(|(a, b)| (at(a), at(b)))));
    }

    /// Move the playhead to `at` seconds (playing or not).
    pub fn locate(&mut self, at: f64) {
        let sample = (at.max(0.0) * self.device.status.sample_rate).round() as u64;
        // Streamed clips load at the new place first (a few ms when cached).
        crate::media::stream::cue(sample, std::time::Duration::from_millis(300));
        self.handle.transport(TransportCommand::Locate(sample));
    }

    /// Switch the metronome and set its meter.
    pub fn set_metronome(&mut self, on: bool, per_bar: u32, note: u32) {
        for (index, value) in [
            (Metronome::ON, if on { 1.0 } else { 0.0 }),
            (Metronome::PER_BAR, f64::from(per_bar)),
            (Metronome::NOTE, f64::from(note)),
        ] {
            self.handle.send_event(
                graph::METRONOME,
                Event {
                    frame: 0,
                    kind: EventKind::Param { index, value },
                },
            );
        }
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        self.handle.transport(TransportCommand::Tempo(bpm));
    }

    /// Set a fader node's manual gain, pan and gate — a track fader, a
    /// send or Main (lands sample-accurately in the next block).
    /// Set fader (or send) `id`. Sends nothing when these are the values
    /// it last took; false when the command ring is full (try again):
    /// re-sending every fader and send of a 113-track session (~6000
    /// events) overflowed the 4096-slot ring, and the faders late in the
    /// list (a return muted at load, then unmuted) never got their update.
    pub fn set_fader(&mut self, id: NodeId, level: f32, pan: f32, gate: f32) -> bool {
        if self.faders.get(&id) == Some(&(level, pan, gate)) {
            return true;
        }
        self.faders.remove(&id);
        for (index, value) in [(Fader::GAIN, level), (Fader::PAN, pan), (Fader::GATE, gate)] {
            if !self.handle.send_event(
                id,
                Event {
                    frame: 0,
                    kind: EventKind::Param {
                        index,
                        value: f64::from(value),
                    },
                },
            ) {
                return false;
            }
        }
        self.faders.insert(id, (level, pan, gate));
        true
    }

    /// How many nodes the graph has.
    #[cfg(test)]
    pub fn nodes(&self) -> usize {
        self.running.len()
    }

    /// Whether the graph has `track`'s send into return `ret`.
    pub fn has_send(&self, track: u32, ret: u32) -> bool {
        self.ids.send(track, ret).is_some()
    }

    /// Set `track`'s send into return `ret` (see [`Rig::set_fader`]). A
    /// send the graph does not have yet has nothing to set: it is built
    /// with the session's values.
    pub fn set_send(&mut self, track: u32, ret: u32, level: f32, gate: f32) -> bool {
        match self.ids.send(track, ret) {
            Some(id) => self.set_fader(id, level, 0.0, gate),
            None => true,
        }
    }

    /// Move a controller (control change, pitch bend, aftertouch) on
    /// the instrument at `node`, now.
    pub fn play_expr(&mut self, node: NodeId, kind: crate::session::ExprKind, value: f32) {
        self.handle.send_event(
            node,
            Event {
                frame: 0,
                kind: kind.event(value),
            },
        );
    }

    /// Send `kind` to the instrument at `node`, now: a live note with
    /// its id and tuning, or one note's own expression.
    pub fn play_now(&mut self, node: NodeId, kind: EventKind) {
        self.handle.send_event(node, Event { frame: 0, kind });
    }

    /// The engine's clock: each device cycle's song frame and host time,
    /// where timestamped controller messages are placed.
    pub fn clock(&self) -> Arc<bitdepth_engine::clock::Clock> {
        self.handle.clock()
    }

    /// Playhead, seconds.
    pub fn position(&self) -> f64 {
        self.handle.position() as f64 / self.device.status.sample_rate.max(1.0)
    }

    /// Peak since the last read, linear: the UI's slot, or with `probe`
    /// the tools' (HTTP API, scripts), which never resets the UI's.
    fn peak(&self, id: NodeId, probe: bool) -> f32 {
        self.meters
            .get(&id)
            .map_or(0.0, |m| if probe { m.take_probe() } else { m.take() })
    }
    pub fn track_peak(&self, track: u32, probe: bool) -> f32 {
        self.peak(graph::meter(track), probe)
    }
    pub fn main_peak(&self, probe: bool) -> f32 {
        self.peak(graph::MAIN_METER, probe)
    }
    pub fn input_peak(&self, probe: bool) -> f32 {
        self.peak(graph::INPUT_METER, probe)
    }

    /// Start a take on every armed audio track: open its files in `dir` and
    /// make its taps (they join the graph on the next rebuild). Returns the
    /// tracks being recorded.
    ///
    /// The take is refused when the disk has no room for a useful one (see
    /// `recording/space.rs`). Once running it stops on its own when a write
    /// fails or free space falls under the floor: [`take_stopped`] turns
    /// true and `on_stop` is called, on the disk thread (it must not end
    /// the take itself: [`detach_take`] waits for that thread).
    ///
    /// [`take_stopped`]: Self::take_stopped
    /// [`detach_take`]: Self::detach_take
    pub fn begin_take(
        &mut self,
        dir: &Path,
        tracks: &[Track],
        io: &IoSetup,
        on_stop: Box<dyn FnOnce() + Send>,
    ) -> Result<Vec<u32>, String> {
        let armed: Vec<&Track> = tracks
            .iter()
            .filter(|t| {
                t.arm
                    && t.kind == Kind::Audio
                    && t.frozen.is_none()
                    && t.parked_plugin_input.is_none()
            })
            .collect();
        if armed.is_empty() {
            return Err("arm a track first (its red dot button)".into());
        }
        if self.device.status.input_channels == 0 && armed.iter().any(|t| t.plugin_input.is_none())
        {
            return Err("no input device: pick one in Audio settings (⌘,)".into());
        }
        for input in armed.iter().filter_map(|t| t.plugin_input) {
            let available = tracks
                .iter()
                .find(|t| t.id == input.track && t.frozen.is_none())
                .and_then(Track::split_instrument)
                .is_some_and(|ins| {
                    ins.uid == input.insert
                        && input.bus < ins.stereo_outputs
                        && !ins.bypass
                        && self.running.contains(&graph::plugin(ins.uid))
                });
            if !available {
                return Err("A selected instrument output is unavailable for recording".into());
            }
        }
        let rate = self.device.status.sample_rate;
        // A printed take is the chain's stereo output; a dry one, the input's channels.
        let width = |t: &Track| {
            if t.print || t.plugin_input.is_some() {
                2
            } else {
                input_channels(t, io, self.device.status.input_channels)
                    .len()
                    .max(1)
            }
        };
        let budget = Budget::of(rate as u32, armed.iter().map(|t| width(t)).sum());
        budget.check_start((self.take_env.free)(dir), armed.len())?;
        self.takes += 1;
        let stats = Arc::new(RecordStats::default());
        let (mut files, mut taps, mut takes) = (Vec::new(), HashMap::new(), Vec::new());
        for t in armed {
            let width = width(t);
            let clip = (0..)
                .map(|n| format!("take-{:03}-{n}.wav", t.id))
                .find(|c| !dir.join(c).exists())
                .unwrap();
            let (tx, rx) = ring::ring::<f32>(rate as usize * 2 * width);
            files.push(TakeFile {
                path: dir.join(&clip),
                channels: width as u16,
                ring: rx,
            });
            taps.insert(t.id, RecordTap::new(tx, stats.clone()));
            takes.push((t.id, clip));
        }
        let (free, folder) = (self.take_env.free.clone(), dir.to_path_buf());
        let options =
            TakeOptions {
                open: self.take_env.open.clone().map(|open| {
                    Box::new(move |path: &Path| open(path)) as bitdepth_engine::TakeOpen
                }),
                space: Some(SpaceGuard {
                    free: Box::new(move || free(&folder)),
                    floor: budget.floor(),
                }),
                on_stop: Some(on_stop),
            };
        let writer = DiskWriter::start_with(files, rate as u32, options).map_err(|e| {
            // Files made before the one that failed hold nothing: they go.
            for (_, clip) in &takes {
                let _ = std::fs::remove_file(dir.join(clip));
            }
            format!("could not start recording: {e}")
        })?;
        let ids = takes.iter().map(|(id, _)| *id).collect();
        self.take = Some(Take {
            number: self.takes,
            late: self.record_latency(),
            writer,
            files: takes,
            taps,
            stats,
        });
        Ok(ids)
    }

    /// How late recorded audio lands against the timeline, seconds: the
    /// device's input and output latency plus the playback path's delay
    /// (monitored inputs skip that delay, so the player heard the song this
    /// late and their playing took the input latency to come back).
    pub fn record_latency(&self) -> f64 {
        let st = &self.device.status;
        let rate = st.sample_rate.max(1.0);
        (st.latency_ms.0 + st.latency_ms.1) / 1000.0 + f64::from(self.output_latency) / rate
    }

    /// Take the running take off the graph: how long to wait for its last
    /// blocks to reach the writer, and the take to finish then.
    pub fn detach_take(&mut self) -> Option<(std::time::Duration, PendingTake)> {
        let take = self.take.take()?;
        let period =
            self.device.status.buffer_frames as f64 / self.device.status.sample_rate.max(1.0);
        Some((
            std::time::Duration::from_secs_f64(period * 4.0),
            PendingTake {
                late: take.late,
                writer: take.writer,
                files: take.files,
                stats: take.stats,
            },
        ))
    }

    /// The running take's (track, clip file) pairs and how late its audio is.
    pub fn take_files(&self) -> Option<(&[(u32, String)], f64)> {
        self.take.as_ref().map(|t| (&t.files[..], t.late))
    }

    /// The running take stopped on its own: nothing more is being written.
    pub fn take_stopped(&self) -> bool {
        self.take.as_ref().is_some_and(|t| t.writer.stopped())
    }

    /// Report `n` hardware inputs, so a test records without a device.
    #[cfg(test)]
    pub fn pretend_inputs(&mut self, n: usize) {
        self.device.status.input_channels = n;
    }

    /// Start a connection scan of these output pairs (it joins the graph
    /// on the next rebuild).
    pub fn begin_scan(&mut self, pairs: Vec<[usize; 2]>) -> Arc<ScanReport> {
        let r = ScanReport::new(self.device.status.input_channels, pairs);
        self.scan = Some(r.clone());
        r
    }

    /// Play `signal` out of device outputs `outs` and record inputs `ins`
    /// (it joins the graph on the next rebuild).
    pub fn begin_probe(
        &mut self,
        signal: Arc<[f32]>,
        outs: Vec<usize>,
        ins: Vec<usize>,
    ) -> Arc<crate::processors::ProbeStatus> {
        let tail = (crate::processors::TAIL_S * self.device.status.sample_rate) as usize;
        let (p, r) = crate::processors::Probe::new(signal, outs, ins, tail);
        let status = r.status.clone();
        self.probe = Some(p);
        self.capture = Some(r);
        status
    }

    /// The capture's recording, once it is finished (it then leaves the
    /// graph on the next rebuild).
    pub fn take_probe(&mut self) -> Option<Vec<Vec<f32>>> {
        let rec = self.capture.as_mut()?.take()?;
        self.capture = None;
        Some(rec)
    }

    /// Give up a capture in progress.
    pub fn cancel_probe(&mut self) {
        self.probe = None;
        self.capture = None;
    }

    /// Whether a capture's probe is in the graph, or joins it on the next rebuild.
    pub fn probing(&self) -> bool {
        self.capture.is_some()
    }

    /// The scan, if one is running or finished but not yet cleared.
    pub fn scan(&self) -> Option<&Arc<ScanReport>> {
        self.scan.as_ref()
    }

    /// Drop the scan (it leaves the graph on the next rebuild).
    pub fn end_scan(&mut self) {
        self.scan = None;
    }

    pub fn recording(&self) -> bool {
        self.take.is_some()
    }
}

/// See [`Rig::latent_in_monitoring`]; `latency` gives an insert's reported latency.
fn latent_in_monitoring(
    tracks: &[Track],
    playback: bool,
    latency: impl Fn(u32) -> Option<u32>,
) -> HashSet<u32> {
    let live = |t: &Track| {
        t.kind == crate::session::Kind::Audio
            && t.frozen.is_none()
            && t.plugin_input.is_none()
            && graph::monitoring(t, playback)
    };
    if !tracks.iter().any(live) {
        return HashSet::new();
    }
    // The groups a monitored track plays through are on its live path too.
    let nodes = crate::session::groups::nodes(tracks);
    let mut carries = vec![false; tracks.len()];
    for i in (0..tracks.len()).filter(|&i| live(&tracks[i])) {
        let mut at = nodes[i].parent;
        while let Some(p) = at {
            carries[p] = true;
            at = nodes[p].parent;
        }
    }
    tracks
        .iter()
        .zip(carries)
        .filter(|(t, carries)| live(t) || t.is_return() || *carries)
        .flat_map(|(t, _)| &t.inserts)
        .filter(|i| latency(i.uid).is_some_and(|l| l > LOW_LATENCY_LIMIT))
        .map(|i| i.uid)
        .collect()
}

/// Turn the beat-based session lane into absolute engine frames. Call only
/// on the control thread, and again whenever tempo or sample rate changes.
fn harmony_lane(
    harmony: &crate::harmony::Harmony,
    tempo_bpm: f64,
    rate: f64,
) -> Box<[(u64, stave_harmony::HarmonyContext)]> {
    let mut beats: Vec<f64> = harmony
        .keys
        .iter()
        .map(|k| k.beat)
        .chain(harmony.chords.iter().map(|c| c.beat))
        .collect();
    beats.sort_by(f64::total_cmp);
    beats.dedup_by(|a, b| *a == *b);
    beats
        .into_iter()
        .map(|beat| {
            let frame = (beat * 60.0 / tempo_bpm * rate).round();
            (
                frame.clamp(0.0, u64::MAX as f64) as u64,
                harmony.context(beat),
            )
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

#[cfg(test)]
mod low_latency_tests {
    use super::*;
    use crate::session::{Kind, Monitor};

    #[test]
    fn harmony_changes_are_published_in_sorted_sample_frames() {
        let mut h = crate::harmony::Harmony::default();
        h.set_chord(8.0, Some(stave_harmony::parse("G7").unwrap()))
            .unwrap();
        h.set_key(0.0, stave_harmony::parse_key("D minor").unwrap())
            .unwrap();
        h.set_chord(0.0, Some(stave_harmony::parse("Dm7").unwrap()))
            .unwrap();
        let lane = harmony_lane(&h, 120.0, 48_000.0);
        assert_eq!(lane.len(), 2);
        assert_eq!(lane[0].0, 0);
        assert_eq!(lane[1].0, 192_000);
        assert_eq!(lane[0].1.key(), h.context(0.0).key());
        assert_eq!(lane[0].1.chord_tones(), h.context(0.0).chord_tones());
    }

    fn insert(uid: u32) -> crate::session::Insert {
        serde_json::from_value(serde_json::json!({"uid": uid, "plugin": "x", "name": "x", "vendor": "", "bypass": false})).unwrap()
    }
    fn track(id: u32, kind: Kind, uids: &[u32]) -> Track {
        let mut t: Track =
            serde_json::from_value(serde_json::json!({"id": id, "name": "t", "kind": kind}))
                .unwrap();
        t.inserts = uids.iter().map(|&u| insert(u)).collect();
        t
    }

    #[test]
    fn latent_plugins_leave_live_paths_and_returns_only_while_monitoring() {
        let lat = |uid: u32| {
            Some(match uid {
                1 | 11 => 2047,
                2 => 93,
                3 => 1023,
                _ => 0,
            })
        };
        let mut vocal = track(10, Kind::Audio, &[1, 2]);
        let other = track(20, Kind::Audio, &[11]);
        let bus = track(30, Kind::Return, &[3]);
        assert!(
            latent_in_monitoring(&[vocal.clone(), other.clone(), bus.clone()], false, lat)
                .is_empty(),
            "no one monitors: nothing leaves"
        );
        vocal.arm = true;
        vocal.monitor = Monitor::In;
        let skip = latent_in_monitoring(&[vocal.clone(), other.clone(), bus.clone()], false, lat);
        assert_eq!(skip, HashSet::from([1, 3]), "the monitored track's 2047 and the return's 1023 leave; 93 stays; the other track is untouched");
        // In a group (inside another), the groups it plays through are on its live path.
        let outer = track(40, Kind::Group, &[41]);
        let mut inner = track(50, Kind::Group, &[51]);
        inner.group = Some(40);
        let mut other_group = track(60, Kind::Group, &[61]);
        other_group.group = None;
        vocal.group = Some(50);
        let mut other = other;
        other.group = Some(60);
        let lat = |uid: u32| Some(if uid > 40 { 4096 } else { lat(uid)? });
        let skip =
            latent_in_monitoring(&[outer, inner, vocal, other_group, other, bus], false, lat);
        assert_eq!(
            skip,
            HashSet::from([1, 3, 41, 51]),
            "the other group's 61 stays"
        );
    }
}

#[cfg(test)]
pub(crate) mod engine_trouble_tests {
    use super::*;
    use bitdepth_engine::{ProcessContext, Processor};

    /// Puts out `first` for one block, then panics.
    pub(crate) struct Breaks {
        pub first: Option<f32>,
    }

    impl Processor for Breaks {
        fn prepare(&mut self, _: f64, _: usize) {}
        fn tail(&self) -> Option<u32> {
            None
        }
        fn process(&mut self, cx: &mut ProcessContext) {
            let value = self.first.take().expect("the test's processor panics");
            cx.outputs[0][..cx.frames].fill(value);
        }
    }

    /// One block of 128 frames from the rig's engine.
    pub(crate) fn render(rig: &mut Rig) -> Vec<f32> {
        let mut engine = rig.lend().unwrap();
        let mut out = vec![0.0f32; 128];
        engine.process(&[], &mut [&mut out[..]], 128);
        rig.restore(engine);
        out
    }

    #[test]
    fn a_device_input_that_is_not_a_number_is_told_once_a_block() {
        struct Through;
        impl Processor for Through {
            fn prepare(&mut self, _: f64, _: usize) {}
            fn tail(&self) -> Option<u32> {
                None
            }
            fn process(&mut self, cx: &mut ProcessContext) {
                cx.outputs[0][..cx.frames].copy_from_slice(&cx.inputs[0][..cx.frames]);
            }
        }
        let mut rig = Rig::without_stream().unwrap();
        let mut g = bitdepth_engine::GraphDesc::new();
        g.add(graph::INPUT, 1, 1, Through)
            .set_input(graph::INPUT)
            .set_output(graph::INPUT);
        rig.handle.submit(g).unwrap();
        let block = |rig: &mut Rig, input: f32| {
            let mut engine = rig.lend().unwrap();
            let mut out = vec![0.0f32; 128];
            engine.process(&[&[input; 128][..]], &mut [&mut out[..]], 128);
            rig.restore(engine);
        };
        block(&mut rig, 0.25);
        assert_eq!(rig.engine_trouble(), None, "a finite input is no trouble");
        block(&mut rig, f32::NAN);
        assert_eq!(rig.engine_trouble(), Some(EngineTrouble::InputNotANumber));
        assert_eq!(rig.engine_trouble(), None, "told once");
        block(&mut rig, f32::INFINITY);
        assert_eq!(rig.engine_trouble(), Some(EngineTrouble::InputNotANumber));
    }

    #[test]
    fn each_trouble_is_told_once_and_a_fault_again_after_it_clears() {
        let mut rig = Rig::without_stream().unwrap();
        let bad = graph::plugin(7);
        rig.play_only(
            bad,
            Breaks {
                first: Some(f32::NAN),
            },
        );
        assert_eq!(rig.engine_trouble(), None, "nothing has run");
        assert_eq!(render(&mut rig), [0.0; 128], "the NaN block is silence");
        assert_eq!(rig.engine_trouble(), Some(EngineTrouble::NotANumber(bad)));
        assert_eq!(rig.engine_trouble(), None, "told once");
        render(&mut rig);
        let crashed = Some(EngineTrouble::Crashed(Fault::Node(bad)));
        assert_eq!(rig.engine_trouble(), crashed);
        assert_eq!(rig.engine_trouble(), None, "told once");
        // A new processor in its place: sound, then the same fault again.
        rig.play_only(bad, Breaks { first: Some(0.5) });
        assert_eq!(render(&mut rig), [0.5; 128]);
        assert_eq!(rig.engine_trouble(), None, "the fault cleared");
        render(&mut rig);
        assert_eq!(rig.engine_trouble(), crashed, "told again");
    }

    #[test]
    fn trouble_names_the_insert_or_the_track_its_node_is_of() {
        let mut track: Track = serde_json::from_value(
            serde_json::json!({"id": 3, "name": "Vocal", "kind": Kind::Audio}),
        )
        .unwrap();
        track.inserts = vec![serde_json::from_value(serde_json::json!(
            {"uid": 7, "plugin": "x", "name": "Fuzz", "vendor": "", "bypass": false}
        ))
        .unwrap()];
        let tracks = [track];
        let text = |t: EngineTrouble| t.text(&tracks);
        assert_eq!(
            text(EngineTrouble::Crashed(Fault::Node(graph::plugin(7)))),
            "Fuzz on Vocal crashed, so the sound is off: remove it to bring the sound back"
        );
        assert_eq!(
            text(EngineTrouble::NotANumber(graph::fader(3))),
            "Vocal put out a signal that is not a number, so it was silenced for a moment"
        );
        assert_eq!(
            text(EngineTrouble::NotANumber(graph::MAIN)),
            "a part of the session put out a signal that is not a number, so it was silenced for a moment"
        );
        assert!(text(EngineTrouble::Crashed(Fault::Engine)).contains("audio engine"));
    }
}

#[cfg(test)]
mod fader_tests {
    use super::*;

    #[test]
    fn unchanged_faders_send_nothing_and_a_full_ring_reports_instead_of_dropping() {
        let mut rig = Rig::without_stream().unwrap();
        // Nothing drains the ring here: fill it with distinct faders.
        let mut set = 0u32;
        while rig.set_fader(graph::fader(set), 1.0, 0.0, 1.0) {
            set += 1;
            assert!(set < 100_000, "the ring never filled");
        }
        assert!(set > 0);
        assert!(
            rig.set_fader(graph::fader(0), 1.0, 0.0, 1.0),
            "an unchanged fader needs no room"
        );
        assert!(
            !rig.set_fader(graph::fader(0), 1.0, 0.0, 0.0),
            "a changed one reports the full ring (to retry), not a silent drop"
        );
        assert!(
            !rig.set_fader(graph::fader(0), 1.0, 0.0, 0.0),
            "and is not remembered as sent"
        );
    }
}

#[cfg(target_arch = "wasm32")]
impl Rig {
    pub fn web_engine(
        &self,
    ) -> Option<std::sync::Arc<std::sync::Mutex<Option<Box<bitdepth_engine::AudioEngine>>>>> {
        self.device.web_engine()
    }
}
