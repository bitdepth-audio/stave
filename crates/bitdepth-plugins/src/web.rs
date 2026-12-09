//! WebAssembly plugin registry & `Insert` adapter for `bitdepth-plugins`.
//!
//! Independent of any specific plugin crate: `bitdepth-daw` (or any host)
//! registers built-in `stave` plugins at startup via [`register_web_plugin`].

use std::sync::{Mutex, OnceLock};

use bitdepth_engine::automation::LaneReader;
use bitdepth_engine::ring::{ring, Consumer, Producer};
use bitdepth_engine::{ProcessContext, Processor};
use stave_core::params::{ParamFlags, ParamId};

use crate::PluginInfo;

pub const MAX_CHANNELS: usize = 32;

#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub id: ParamId,
    pub name: String,
    pub group: String,
    pub unit: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub step_count: u32,
    pub step_names: Vec<String>,
    pub flags: ParamFlags,
    pub read_only: bool,
    pub program: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Notices {
    pub latency_changed: bool,
    pub tail_changed: bool,
    pub params_changed: bool,
    pub restart_requested: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum EditorOwner {
    Web,
}

pub trait WebDsp: Send {
    fn prepare(&mut self, sample_rate: f64, max_block: usize);
    fn latency(&self) -> u32 {
        0
    }
    fn tail(&self) -> Option<u32> {
        None
    }
    fn process(&mut self, ctx: &mut ProcessContext<'_>, sets: &[(u32, f64)]);
    fn set_param(&mut self, index: u32, normalized: f64);
}

pub trait WebUi: Send {
    fn name(&self) -> &str;
    fn is_instrument(&self) -> bool;
    fn channels(&self) -> (usize, usize);
    fn params(&self) -> &[ParamInfo];
    fn default_value(&mut self, index: u32) -> Option<f64>;
    fn display(&mut self, index: u32, normalized: f64) -> Option<String>;
    fn plain_value(&mut self, index: u32, normalized: f64) -> Option<f64>;
    fn value(&mut self, index: u32) -> Option<f64>;
    fn set_value(&mut self, index: u32, normalized: f64);
    fn presets(&self) -> &[String];
    fn apply_preset(&mut self, index: usize) -> Vec<(u32, f64)>;
    fn save_state(&mut self) -> Result<Vec<u8>, String>;
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), String>;
}

pub struct WebPluginEntry {
    pub info: PluginInfo,
    pub open: fn(f64, usize) -> (Box<dyn WebDsp>, Box<dyn WebUi>),
}

static REGISTRY: OnceLock<Mutex<Vec<WebPluginEntry>>> = OnceLock::new();

pub fn register_web_plugin(entry: WebPluginEntry) {
    let reg = REGISTRY.get_or_init(|| Mutex::new(Vec::new()));
    reg.lock().unwrap().push(entry);
}

pub fn scan() -> Vec<PluginInfo> {
    let Some(reg) = REGISTRY.get() else {
        return Vec::new();
    };
    reg.lock().unwrap().iter().map(|e| e.info.clone()).collect()
}

pub struct Insert;

impl Insert {
    pub fn open(
        info: &PluginInfo,
        sample_rate: f64,
        max_block: usize,
    ) -> Result<(InsertProcessor, InsertControl), String> {
        let reg = REGISTRY
            .get()
            .ok_or_else(|| "no web plugins registered".to_string())?;
        let guard = reg.lock().unwrap();
        let entry = guard
            .iter()
            .find(|e| e.info.id == info.id || e.info.name.eq_ignore_ascii_case(&info.name))
            .ok_or_else(|| format!("plugin not available in web build: {}", info.name))?;
        let (mut dsp, ui) = (entry.open)(sample_rate, max_block);
        dsp.prepare(sample_rate, max_block);
        let (set_tx, set_rx) = ring::<(u32, f64)>(1024);
        let proc = InsertProcessor {
            dsp,
            set_rx,
            scratch: Vec::with_capacity(64),
            lanes: Vec::new(),
            sample_rate,
        };
        let ctrl = InsertControl { ui, set_tx };
        Ok((proc, ctrl))
    }

    /// The browser's plugins have one stereo output: refused.
    pub fn open_stereo_outputs(
        info: &PluginInfo,
        _sample_rate: f64,
        _max_block: usize,
        _buses: usize,
    ) -> Result<(InsertProcessor, InsertControl), String> {
        Err(no_output_buses(&info.name))
    }
}

fn no_output_buses(name: &str) -> String {
    format!("{name} has one stereo output in the browser")
}

/// One parameter's lane and the value it last set (`None` while the lane
/// does not drive the parameter).
struct ParamLane {
    index: u32,
    lane: LaneReader,
    last: Option<f32>,
}

pub struct InsertProcessor {
    dsp: Box<dyn WebDsp>,
    set_rx: Consumer<(u32, f64)>,
    scratch: Vec<(u32, f64)>,
    lanes: Vec<ParamLane>,
    sample_rate: f64,
}

impl InsertProcessor {
    pub fn automate(&mut self, index: u32, lane: LaneReader) -> Result<(), String> {
        self.lanes.retain(|l| l.index != index);
        self.lanes.push(ParamLane {
            index,
            lane,
            last: None,
        });
        Ok(())
    }
}

impl Processor for InsertProcessor {
    fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.sample_rate = sample_rate;
        self.dsp.prepare(sample_rate, max_block);
    }

    fn latency(&self) -> u32 {
        self.dsp.latency()
    }

    fn tail(&self) -> Option<u32> {
        self.dsp.tail()
    }

    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        self.scratch.clear();
        while let Some(pair) = self.set_rx.pop() {
            if self.scratch.len() < 64 {
                self.scratch.push(pair);
            }
            self.dsp.set_param(pair.0, pair.1);
        }
        // Each playing lane sets its parameter to the value at the block's
        // first frame, when that moved: a block is this build's resolution.
        let beat = ctx.transport.beat(self.sample_rate);
        for l in &mut self.lanes {
            let value = l.lane.value_at(beat).filter(|_| ctx.transport.playing);
            if let Some(v) = value.filter(|v| l.last != Some(*v)) {
                self.dsp.set_param(l.index, f64::from(v));
            }
            l.last = value;
        }
        self.dsp.process(ctx, &self.scratch);
    }
}

pub struct InsertControl {
    ui: Box<dyn WebUi>,
    set_tx: Producer<(u32, f64)>,
}

impl InsertControl {
    pub fn name(&self) -> &str {
        self.ui.name()
    }
    pub fn is_instrument(&self) -> bool {
        self.ui.is_instrument()
    }
    pub fn stereo_output_buses(&self) -> &[String] {
        &[]
    }
    pub fn channels(&self) -> (usize, usize) {
        self.ui.channels()
    }
    pub fn params(&self) -> &[ParamInfo] {
        self.ui.params()
    }
    pub fn param_index(&self, name: &str) -> Option<u32> {
        self.ui
            .params()
            .iter()
            .position(|p| p.name == name)
            .map(|i| i as u32)
    }
    pub fn default_value(&mut self, index: u32) -> Option<f64> {
        self.ui.default_value(index)
    }
    pub fn display(&mut self, index: u32, normalized: f64) -> Option<String> {
        self.ui.display(index, normalized)
    }
    pub fn plain_value(&mut self, index: u32, normalized: f64) -> Option<f64> {
        self.ui.plain_value(index, normalized)
    }
    pub fn value(&mut self, index: u32) -> Option<f64> {
        self.ui.value(index)
    }
    pub fn pending_values(&self) -> Vec<(u32, f64, bool)> {
        Vec::new()
    }
    pub fn can_queue_edits(&self, count: usize) -> bool {
        count <= 1024
    }
    pub fn set_value(&mut self, index: u32, normalized: f64) -> bool {
        self.ui.set_value(index, normalized);
        self.set_tx.push((index, normalized)).is_ok()
    }
    pub fn save_state(&mut self) -> Result<Vec<u8>, String> {
        self.ui.save_state()
    }
    pub fn load_state(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.ui.load_state(bytes)
    }
    pub fn presets(&self) -> &[String] {
        self.ui.presets()
    }
    pub fn apply_preset(&mut self, index: usize) -> bool {
        let updates = self.ui.apply_preset(index);
        if updates.is_empty() && index >= self.ui.presets().len() {
            return false;
        }
        for (idx, val) in updates {
            let _ = self.set_tx.push((idx, val));
        }
        true
    }
    pub fn poll(&mut self) -> Notices {
        Notices::default()
    }
    pub fn needs_reopen(&self) -> bool {
        false
    }
    pub fn reactivate(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// The browser's plugins have one stereo output: refused.
    pub fn reconfigure_stereo_outputs(&mut self, _buses: usize) -> Result<(), String> {
        Err(no_output_buses(self.ui.name()))
    }
    pub fn editor_owner(&self) -> Option<EditorOwner> {
        Some(EditorOwner::Web)
    }
}
