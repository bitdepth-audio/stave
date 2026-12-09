//! A hosted plugin as an engine insert: [`Insert::open`] returns the
//! audio half ([`InsertProcessor`], a `bitdepth_engine::Processor`) and
//! the main-thread half ([`InsertControl`]). They share the plugin and
//! two lock-free rings: parameter sets from the control, drained at the
//! start of each block, and automation values back, so the plugin's own
//! controller (and editor) follows the lanes.
//!
//! ```text
//! open.rs        PluginInfo → stave-host's Opened
//! processor.rs   InsertProcessor: the Processor impl
//! control.rs     InsertControl: params, state, presets, notices, editor
//! lane.rs        one parameter's automation lane → changes
//! timeline.rs    a block's sorted, preallocated changes or notes
//! notes.rs       engine notes → stave-host notes, held keys
//! channels.rs    track ↔ plugin channel-count folding
//! transport.rs   engine Transport → stave-host TransportInfo
//! pool.rs        engine TaskPool → stave-host TaskPool
//! ```

mod channels;
mod control;
mod lane;
mod notes;
mod open;
mod pool;
mod processor;
mod timeline;
mod transport;

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use bitdepth_engine::ring::ring;
use stave_host::config::{HostConfig, SampleRate};

use crate::PluginInfo;

pub use channels::MAX_CHANNELS;
pub use control::InsertControl;
pub use processor::InsertProcessor;

/// Parameter sets the control may queue between two blocks.
const SET_CAPACITY: usize = 1024;

/// A parameter edit in submission order. A state restore supersedes older edits.
#[derive(Clone, Copy)]
struct Set {
    ticket: u64,
    index: u32,
    value: f64,
}

#[derive(Default)]
struct Delivery {
    /// Written after the processor has finished the block containing this ticket.
    processed: AtomicU64,
    /// Tickets queued before the most recent state restore.
    discarded: AtomicU64,
}

/// Automation values the processor may report between two control polls.
const ECHO_CAPACITY: usize = 4096;

/// Opens plugins as inserts.
pub struct Insert;

impl Insert {
    /// Open `info`'s plugin at `sample_rate` with blocks of up to
    /// `max_block` frames, split into its audio and main-thread halves.
    /// Call on the main thread: the control stays there.
    pub fn open(
        info: &PluginInfo,
        sample_rate: f64,
        max_block: usize,
    ) -> Result<(InsertProcessor, InsertControl), String> {
        Self::open_outputs(info, sample_rate, max_block, None)
    }

    /// Opt into independent native VST3 output buses. The engine node must
    /// expose two channels per bus, in the same order as the instrument.
    pub fn open_stereo_outputs(
        info: &PluginInfo,
        sample_rate: f64,
        max_block: usize,
        buses: usize,
    ) -> Result<(InsertProcessor, InsertControl), String> {
        if !(1..=MAX_CHANNELS / 2).contains(&buses) {
            return Err(format!(
                "Choose between 1 and {} stereo output buses",
                MAX_CHANNELS / 2
            ));
        }
        Self::open_outputs(info, sample_rate, max_block, Some(buses))
    }

    fn open_outputs(
        info: &PluginInfo,
        sample_rate: f64,
        max_block: usize,
        buses: Option<usize>,
    ) -> Result<(InsertProcessor, InsertControl), String> {
        let config = HostConfig {
            sample_rate: SampleRate::new(sample_rate).map_err(|e| e.to_string())?,
            max_block: NonZeroUsize::new(max_block).ok_or("the block size must not be zero")?,
            ..HostConfig::default()
        };
        let opened = match buses {
            Some(count) => match (info.format, &info.id) {
                (crate::Format::Vst3, crate::PluginId::Bundle(path)) => {
                    let plugin =
                        stave_host::plugin::LoadedPlugin::open_stereo_outputs(path, config, count)
                            .map_err(|e| e.to_string())?;
                    stave_host::opened::Opened::Plugin(Box::new(plugin))
                }
                (crate::Format::Vst3, crate::PluginId::Vst3Class(path, cid_hex)) => {
                    let cid = open::parse_cid(cid_hex)?;
                    let plugin = stave_host::plugin::LoadedPlugin::open_class_stereo_outputs(
                        path, config, count, cid,
                    )
                    .map_err(|e| e.to_string())?;
                    stave_host::opened::Opened::Plugin(Box::new(plugin))
                }
                _ => return Err("Independent output buses require a VST3 plugin".into()),
            },
            None => open::open(info, config)?,
        };
        let stereo_outputs: Vec<String> = match &opened {
            stave_host::opened::Opened::Plugin(p) => p
                .info()
                .stereo_output_buses
                .iter()
                .take(MAX_CHANNELS / 2)
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let (plugin, controller) = opened.split();
        let layout = plugin.layout();
        if layout.inputs > MAX_CHANNELS || layout.outputs > MAX_CHANNELS {
            return Err(format!(
                "{} has {} inputs and {} outputs; inserts take at most {MAX_CHANNELS}",
                controller.name(),
                layout.inputs,
                layout.outputs
            ));
        }
        let (set_tx, set_rx) = ring(SET_CAPACITY.max(controller.params().len()));
        let delivery = Arc::new(Delivery::default());
        let (echo_tx, echo_rx) = ring(ECHO_CAPACITY);
        let stale = Arc::new(AtomicBool::new(false));
        let capacity = if layout.is_instrument() {
            (2 * stereo_outputs.len()).max(layout.outputs)
        } else {
            layout.outputs
        };
        let links = processor::Links {
            sets: set_rx,
            echo: echo_tx,
            delivery: Arc::clone(&delivery),
            stale: Arc::clone(&stale),
        };
        let processor = InsertProcessor::new(
            plugin,
            controller.params().len(),
            capacity,
            buses.is_some() || capacity > layout.outputs,
            links,
        );
        let control = InsertControl::new(
            controller,
            layout,
            stereo_outputs,
            set_tx,
            echo_rx,
            delivery,
            stale,
        );
        Ok((processor, control))
    }
}
