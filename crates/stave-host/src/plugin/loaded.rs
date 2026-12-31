//! `LoadedPlugin` — a VST3 instance, activated and processing, as an
//! [`Instance`]. Built by [`open`](super::open); its COM objects live in
//! a [`Vst3Core`], which tears them down in spec order.

use std::path::PathBuf;

use stave_telemetry::Telemetry;

use super::com::event_list::EventList;
use super::com::param_changes::ParamChanges;
use super::controller::ControllerHandle;
use super::core::Vst3Core;
use super::factory::ClassInfo;
use super::telemetry::TelemetryRef;
use super::trace::LoadTrace;
use super::transport::Transport;
use crate::instance::{Instance, Layout, PluginMessage, StateError, Tail, TapReading};
use crate::param::{Param, ParamError};
use stave_core::Event;

/// How the plugin's parameters are reached.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerKind {
    None,
    /// The component is its own controller (stave plugins).
    SingleObject,
    /// A separate controller object (the commercial norm).
    Separate,
}

/// What was loaded, and how the load went.
#[derive(Clone, Debug, serde::Serialize)]
pub struct PluginInfo {
    pub bundle: Option<PathBuf>,
    pub class: ClassInfo,
    pub factory_vendor: Option<String>,
    pub controller: ControllerKind,
    /// Component and controller wired via IConnectionPoint.
    pub connected: bool,
    pub event_inputs: bool,
    /// Contiguous advertised L/R output pairs, in native bus order.
    pub stereo_output_buses: Vec<String>,
    /// A stave plugin: its telemetry is readable.
    pub stave_telemetry: bool,
    pub load: LoadTrace,
}

/// Host-side counters: everything the host had to refuse, by cause.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct HostStats {
    pub blocks: u64,
    /// Note events past the per-block event capacity.
    pub dropped_events: u64,
    /// Parameter changes past the per-block queue capacity (expression
    /// mapped to a parameter included).
    pub dropped_param_changes: u64,
    /// Expression (CC, pitch bend, pressure) the plugin maps to no
    /// parameter through `IMidiMapping`.
    pub unmapped_expression: u64,
    /// Controller edits past the edit queue's capacity.
    pub dropped_edits: u64,
    /// Per-note expression the plugin has no way to take: a kind it
    /// does not declare, or one MPE cannot carry.
    pub uncarried_note_expression: u64,
}

/// Audio buffers the plugin reads and writes through raw pointers.
pub(super) struct Io {
    /// Input scratch: plugins may write their inputs; callers' never are.
    pub inputs: Vec<Vec<f32>>,
    /// Output channels beyond what the caller supplied.
    pub spare_outputs: Vec<Vec<f32>>,
    pub in_ptrs: Vec<*mut f32>,
    pub out_ptrs: Vec<*mut f32>,
    /// Native descriptors for activated buses, backed by contiguous parts of out_ptrs.
    pub out_buses: Vec<stave_vst3_sys::AudioBusBuffers>,
    output_width: usize,
}

impl Io {
    pub fn new(layout: &Layout, bus_count: usize) -> Self {
        let mut inputs = vec![vec![0.0; layout.max_block]; layout.inputs];
        let in_ptrs = inputs.iter_mut().map(Vec::as_mut_ptr).collect();
        Self {
            inputs,
            spare_outputs: vec![vec![0.0; layout.max_block]; layout.outputs],
            in_ptrs,
            out_ptrs: vec![std::ptr::null_mut(); layout.outputs],
            output_width: layout.outputs.checked_div(bus_count).unwrap_or(0),
            out_buses: (0..bus_count)
                .map(|_| stave_vst3_sys::AudioBusBuffers {
                    num_channels: 0,
                    silence_flags: 0,
                    channel_buffers_32: std::ptr::null_mut(),
                })
                .collect(),
        }
    }

    /// Rebind the native descriptors to this block's flat channel pointers.
    /// All output buses have equal width: the normal primary bus, or L/R pairs.
    pub fn bind_output_buses(&mut self, outputs: usize) -> usize {
        let count = outputs.checked_div(self.output_width).unwrap_or(0);
        if count == 0 {
            return 0;
        }
        let width = self.output_width;
        for (bus, channels) in self.out_buses[..count]
            .iter_mut()
            .zip(self.out_ptrs[..outputs].chunks_exact_mut(width))
        {
            bus.num_channels = width as i32;
            bus.silence_flags = 0;
            bus.channel_buffers_32 = channels.as_mut_ptr();
        }
        count
    }
}

pub struct LoadedPlugin {
    pub(super) layout: Layout,
    pub(super) info: PluginInfo,
    pub(super) io: Io,
    pub(super) events: Box<EventList>,
    pub(super) changes: Box<ParamChanges>,
    pub(super) transport: Transport,
    pub(super) chunk_events: Vec<Event>,
    pub(super) stats: HostStats,
    pub(super) telemetry: *const Telemetry,
    /// The COM objects; dropped last.
    pub(super) core: Vst3Core,
}

// SAFETY: a LoadedPlugin is used by one thread at a time (built on the
// UI thread, then moved whole into the audio callback). Its raw
// pointers reference the plugin's heap objects and its own buffers,
// never thread-local state.
unsafe impl Send for LoadedPlugin {}

impl LoadedPlugin {
    /// Save the VST3 edit-controller chunk (`IEditController::getState`).
    pub fn save_controller_state(&mut self) -> Result<Vec<u8>, StateError> {
        self.core.save_controller_state()
    }

    /// Restore the VST3 edit-controller chunk (`IEditController::setState`).
    pub fn load_controller_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        self.core.load_controller_state(bytes)
    }

    /// Save this VST3 instance as a standard `.vstpreset` file.
    pub fn save_preset(&mut self, path: impl AsRef<std::path::Path>) -> Result<(), PresetIoError> {
        use stave_preset::{ClassId, MetaInfo, VstPreset};
        let comp = self.core.save_state()?;
        let cont = if self.core.controller.is_some() {
            Some(self.core.save_controller_state()?)
        } else {
            None
        };
        let class_id = ClassId::from_tuid(self.info.class.cid);
        let info = MetaInfo {
            name: Some(self.info.class.name.clone()),
            plugin_name: Some(self.info.class.name.clone()),
            ..MetaInfo::default()
        };
        let bytes = VstPreset::new(class_id, comp, cont, &info).to_bytes()?;
        std::fs::write(path, bytes)?;
        Ok(())
    }

    /// Load a `.vstpreset`, refusing another plugin's class id before
    /// passing any chunk bytes to the plugin.
    pub fn load_preset(&mut self, path: impl AsRef<std::path::Path>) -> Result<(), PresetIoError> {
        use stave_preset::{ClassId, VstPreset};
        let bytes = std::fs::read(path)?;
        let preset = VstPreset::parse(&bytes)?;
        let expected = ClassId::from_tuid(self.info.class.cid);
        if !preset.class_id.same(&expected) {
            return Err(PresetIoError::WrongClass {
                expected,
                found: preset.class_id,
            });
        }
        let comp = preset.component().ok_or(PresetIoError::MissingComponent)?;
        self.core.load_state(comp)?;
        if let Some(cont) = preset.controller() {
            self.core.load_controller_state(cont)?;
        }
        Ok(())
    }

    pub fn info(&self) -> &PluginInfo {
        &self.info
    }

    pub fn stats(&self) -> HostStats {
        HostStats {
            dropped_edits: self
                .core
                .controller
                .as_ref()
                .map_or(0, |c| c.edits().dropped()),
            ..self.stats
        }
    }

    /// A handle UIs keep across the plugin's move to the audio thread.
    pub fn controller_handle(&self) -> Option<ControllerHandle> {
        self.core.controller.as_ref().map(|c| c.handle().clone())
    }

    /// The object that creates the plugin's editor view: the controller
    /// (the separate one for split plugins — the live instance's, never
    /// a ghost), else the component. Borrowed: valid while this lives.
    pub fn editor_owner_raw(&self) -> *mut stave_vst3_sys::FUnknown {
        self.core.editor_owner()
    }

    /// The plugin's telemetry, for callers that must keep its address
    /// after this value moves (the audio callback). Valid while the
    /// instance lives; null for non-stave plugins.
    pub fn telemetry_raw(&self) -> *const Telemetry {
        self.telemetry
    }

    fn telemetry(&self) -> Option<TelemetryRef<'_>> {
        // SAFETY: owned by the instance, which `self` keeps alive.
        unsafe { self.telemetry.as_ref() }.map(TelemetryRef)
    }

    pub(super) fn activate(&mut self) -> Result<(), super::HostError> {
        self.core.set_active(true)?;
        self.core.set_processing(true)
    }

    /// One plugin call over ≤ max_block frames whose pointers are set.
    fn process_raw(&mut self, frames: usize) {
        if let Some(c) = &self.core.controller {
            self.changes.clear();
            while let Some((id, norm)) = c.edits().pop() {
                if !self.changes.push(id, 0, norm) {
                    self.stats.dropped_param_changes += 1;
                }
            }
        }
        let unsent = self.events.set(&self.chunk_events);
        self.stats.dropped_events += unsent.dropped as u64;
        self.stats.uncarried_note_expression += unsent.uncarried as u64;
        let context = self.transport.next_block(frames);
        // SAFETY: the pointers in `io` are set for `frames` frames (the
        // caller's contract) and `context` is the transport's, live.
        unsafe {
            super::processor::call_process(
                &self.core.processor,
                &self.layout,
                &mut self.io,
                &mut self.changes,
                &mut self.events,
                context,
                frames,
            )
        };
        self.stats.blocks += 1;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PresetIoError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Format(#[from] stave_preset::Error),
    #[error(transparent)]
    State(#[from] StateError),
    #[error("preset class id {found} does not match plugin class id {expected}")]
    WrongClass {
        expected: stave_preset::ClassId,
        found: stave_preset::ClassId,
    },
    #[error("preset has no Comp component state chunk")]
    MissingComponent,
}

/// The frames a `process` call may run: the shortest of the first
/// `n_in` inputs and `n_out` outputs (the channels the plugin touches),
/// or 0 when the caller passed none of them.
fn run_length(inputs: &[&[f32]], outputs: &[&mut [f32]], n_in: usize, n_out: usize) -> usize {
    let ins = inputs.iter().take(n_in).map(|c| c.len());
    let outs = outputs.iter().take(n_out).map(|c| c.len());
    ins.chain(outs).min().unwrap_or(0)
}

impl Instance for LoadedPlugin {
    fn layout(&self) -> Layout {
        self.layout
    }

    fn latency(&self) -> u32 {
        self.core.latency()
    }

    fn tail(&self) -> Tail {
        self.core.tail()
    }

    /// Any length: split into `max_block` chunks, events re-based per chunk.
    ///
    /// The run is the shortest channel the plugin reads or writes (every
    /// input and output up to the layout's counts), so a ragged caller can
    /// never make the plugin read or write past a slice. Output frames past
    /// that run are silenced rather than left stale.
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], events: &[Event]) {
        let total = run_length(inputs, outputs, self.layout.inputs, self.layout.outputs);
        for out in outputs.iter_mut().take(self.layout.outputs) {
            out[total..].fill(0.0);
        }
        let mut start = 0;
        while start < total {
            let n = (total - start).min(self.layout.max_block);
            for (c, scratch) in self.io.inputs.iter_mut().enumerate() {
                match inputs.get(c) {
                    Some(src) => scratch[..n].copy_from_slice(&src[start..start + n]),
                    None => scratch[..n].fill(0.0),
                }
            }
            for c in 0..self.layout.outputs {
                self.io.out_ptrs[c] = match outputs.get_mut(c) {
                    Some(out) => out[start..].as_mut_ptr(),
                    None => self.io.spare_outputs[c].as_mut_ptr(),
                };
            }
            self.chunk_events.clear();
            self.chunk_events.extend(
                events
                    .iter()
                    .filter(|e| (start..start + n).contains(&e.frame))
                    .map(|e| Event {
                        frame: e.frame - start,
                        ..*e
                    }),
            );
            self.process_raw(n);
            start += n;
        }
    }

    fn params(&self) -> Vec<Param> {
        self.core
            .controller
            .as_ref()
            .map_or_else(Vec::new, |c| c.handle().params())
    }

    fn set_param(&mut self, name: &str, value: f64) -> Result<(), ParamError> {
        self.core
            .controller
            .as_ref()
            .ok_or_else(|| ParamError::NotFound(name.into()))?
            .handle()
            .set(name, value)
    }

    fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        self.core.save_state()
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        self.core.load_state(bytes)
    }

    fn taps(&self) -> Vec<TapReading> {
        self.telemetry().map(TelemetryRef::taps).unwrap_or_default()
    }

    fn messages(&self, from: u64) -> Vec<PluginMessage> {
        self.telemetry()
            .map(|t| t.messages(from))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod output_tests {
    use super::*;

    #[test]
    fn each_native_stereo_descriptor_writes_only_its_pair() {
        let layout = Layout {
            inputs: 0,
            outputs: 12,
            sample_rate: 48_000.0,
            max_block: 8,
        };
        let mut io = Io::new(&layout, 6);
        let mut guard = [[-1.0f32; 10]; 12];
        for (ptr, channel) in io.out_ptrs.iter_mut().zip(&mut guard) {
            *ptr = channel[1..9].as_mut_ptr();
        }
        assert_eq!(io.bind_output_buses(12), 6);
        for (index, bus) in io.out_buses.iter_mut().enumerate() {
            assert_eq!(bus.num_channels, 2);
            assert_eq!(bus.silence_flags, 0);
            for channel in 0..2 {
                // SAFETY: Io has bound two pointers to distinct eight-frame
                // slices of guard, as it does with each plugin process call.
                let data = unsafe {
                    std::slice::from_raw_parts_mut(*bus.channel_buffers_32.add(channel), 8)
                };
                data.fill((2 * index + channel) as f32);
            }
            bus.silence_flags = 3;
        }
        for (index, samples) in guard.iter().enumerate() {
            assert_eq!(samples[1..9], [index as f32; 8]);
            assert_eq!((samples[0], samples[9]), (-1.0, -1.0));
        }
        assert_eq!(io.bind_output_buses(12), 6);
        assert!(io.out_buses.iter().all(|b| b.silence_flags == 0));
    }
}
