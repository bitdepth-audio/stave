//! `ClapInstance` — an opened CLAP plugin, both halves held together, as
//! an [`Instance`] for the offline tools (bench, validate, play), and
//! [`ClapInstance::split`] for an engine.
//!
//! As an `Instance` it is one owner's: whichever thread calls it is the
//! plugin's main thread for that call (a tool may move it whole to an
//! audio thread), and the audio role is held inside `process`. A
//! `set_param` is applied at once through `params.flush`, so it reads
//! back before the next block.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use stave_core::Event;

use super::control::ClapPort;
use super::processor::{ClapProcessor, ClapStats};
use crate::instance::{Instance, Layout, StateError, Tail};
use crate::param::{Param, ParamError};
use crate::preset::PresetIoError;
use crate::realtime::{Block, ControlPort, Controller, ParamInfo, Processor};

/// What was opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClapInfo {
    /// The bundle or library; `None` for a linked entry.
    pub path: Option<PathBuf>,
    /// The plugin's CLAP id ("com.example.tilt").
    pub id: String,
    pub name: String,
    pub vendor: String,
}

/// An opened, active, processing CLAP plugin (see the module).
pub struct ClapInstance {
    pub(super) info: ClapInfo,
    pub(super) processor: ClapProcessor,
    /// The main-thread half; a cell because clack's main-thread calls
    /// take `&mut` and `Instance::params` takes `&self`.
    pub(super) port: RefCell<ClapPort>,
    pub(super) params: Arc<[ParamInfo]>,
    /// One chunk's events, re-based (capacity reserved at open).
    pub(super) chunk_events: Vec<Event>,
}

// SAFETY: an offline instance is used by one thread at a time (`&mut` for
// every call), and claims that thread as the plugin's main thread on each
// main-thread call; the plugin is never called from two threads at once.
unsafe impl Send for ClapInstance {}

/// The file extension CLAP plugins open by.
pub const EXTENSION: &str = "clap";

impl ClapInstance {
    pub fn info(&self) -> &ClapInfo {
        &self.info
    }

    pub fn stats(&self) -> ClapStats {
        self.processor.stats()
    }

    /// The real-time half and the main-thread half. The calling thread
    /// becomes the plugin's main thread for good.
    pub fn split(self) -> (ClapProcessor, Controller) {
        let port = self.port.into_inner();
        port.claim_main();
        let name = self.info.name.clone();
        let params = self.params.to_vec();
        (
            self.processor,
            Controller::new(name, params, Box::new(port)),
        )
    }

    fn writable(&self, name: &str) -> Result<(u32, &ParamInfo), ParamError> {
        let i = crate::param::position(&self.params, name, |p| &p.name)
            .ok_or_else(|| ParamError::NotFound(name.into()))?;
        let p = &self.params[i];
        if p.read_only {
            return Err(ParamError::ReadOnly(p.name.clone()));
        }
        Ok((i as u32, p))
    }
}

impl Instance for ClapInstance {
    fn layout(&self) -> Layout {
        self.processor.layout
    }

    /// Read live (`latency.get`, a main-thread call).
    fn latency(&self) -> u32 {
        let mut port = self.port.borrow_mut();
        port.claim_main();
        port.query_latency()
    }

    fn tail(&self) -> Tail {
        self.processor.tail()
    }

    /// Any length: `max_block` chunks, events re-based per chunk.
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], events: &[Event]) {
        let l = self.processor.layout;
        let ins = inputs.iter().take(l.inputs).map(|c| c.len());
        let outs = outputs.iter().take(l.outputs).map(|c| c.len());
        let total = ins.chain(outs).min().unwrap_or(0);
        for out in outputs.iter_mut() {
            if let Some(rest) = out.get_mut(total..) {
                rest.fill(0.0);
            }
        }
        let mut start = 0;
        while start < total {
            let n = (total - start).min(l.max_block);
            self.chunk_events.clear();
            let room = self.chunk_events.capacity();
            self.chunk_events.extend(
                events
                    .iter()
                    .filter(|e| (start..start + n).contains(&e.frame))
                    .take(room)
                    .map(|e| Event {
                        frame: e.frame - start,
                        ..*e
                    }),
            );
            let cx = Block::new(&self.chunk_events, &[]);
            self.processor.run_block(inputs, outputs, start, n, &cx);
            start += n;
        }
    }

    /// Every param, values read live (main-thread calls).
    fn params(&self) -> Vec<Param> {
        let mut port = self.port.borrow_mut();
        port.claim_main();
        self.params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let value = port.value(i as u32, p);
                Param {
                    id: p.id,
                    name: p.name.clone(),
                    group: p.group.clone(),
                    unit: p.unit.clone(),
                    min: p.min,
                    max: p.max,
                    default: p.default,
                    value,
                    normalized: p.linear_normalized(value),
                    step_count: p.step_count,
                    step_names: p.step_names.clone(),
                    flags: p.flags,
                    read_only: p.read_only,
                    program: p.program,
                }
            })
            .collect()
    }

    fn set_param(&mut self, name: &str, value: f64) -> Result<(), ParamError> {
        let (index, p) = self.writable(name)?;
        if !(p.min..=p.max).contains(&value) {
            return Err(ParamError::OutOfRange {
                name: p.name.clone(),
                min: p.min,
                max: p.max,
            });
        }
        let normalized = p.linear_normalized(value);
        if !self.processor.flush(index, normalized) {
            return Err(ParamError::NotFound(name.into()));
        }
        Ok(())
    }

    fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        let port = self.port.get_mut();
        port.claim_main();
        port.save_state()
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        let port = self.port.get_mut();
        port.claim_main();
        port.load_state(bytes)
    }

    /// A `.vstpreset` through the plugin's own `preset-load`
    /// (`from_location`, a file), so the plugin checks the class id
    /// against the one its VST3 build really has and loads the `Comp`
    /// chunk itself; its `on_error` text is the refusal. A plugin without
    /// `preset-load`, and a VST2 `.fxp`/`.fxb`, load through the state
    /// ([`crate::preset::load`]).
    fn load_preset(&mut self, path: &Path) -> Result<(), PresetIoError> {
        let mut magic = [0; 4];
        let vst2 = std::fs::File::open(path)
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
            .is_ok()
            && &magic == b"CcnK";
        if !vst2 {
            let absolute = std::path::absolute(path)?;
            let c_path = std::ffi::CString::new(absolute.to_string_lossy().into_owned())
                .map_err(|e| PresetIoError::Io(std::io::Error::other(e)))?;
            let port = self.port.get_mut();
            port.claim_main();
            if let Some(loaded) = port.load_preset_file(&c_path) {
                return loaded.map_err(|reason| PresetIoError::Refused { reason });
            }
        }
        crate::preset::load(self, path)
    }

    /// A CLAP has no VST3 class id of its own. A stave plugin's VST3
    /// twin derives its id from the plugin id, so that is the one a
    /// preset from either format carries and loads into both.
    fn preset_class(&self) -> Option<stave_preset::ClassId> {
        Some(stave_preset::ClassId::derived(&self.info.id, "component"))
    }
}
