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
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use bitdepth_engine::ring::ring;
use stave_host::config::{HostConfig, SampleRate};

use crate::PluginInfo;

pub use channels::MAX_CHANNELS;
pub use control::InsertControl;
pub use processor::InsertProcessor;

/// Parameter sets the control may queue between two blocks.
const SET_CAPACITY: usize = 1024;

/// Automation values the processor may report between two control polls.
const ECHO_CAPACITY: usize = 4096;

/// Opens plugins as inserts.
pub struct Insert;

impl Insert {
    /// Open `info`'s plugin at `sample_rate` with blocks of up to
    /// `max_block` frames, split into its audio and main-thread halves.
    /// Call on the main thread: the control stays there.
    pub fn open(info: &PluginInfo, sample_rate: f64, max_block: usize) -> Result<(InsertProcessor, InsertControl), String> {
        let config = HostConfig {
            sample_rate: SampleRate::new(sample_rate).map_err(|e| e.to_string())?,
            max_block: NonZeroUsize::new(max_block).ok_or("the block size must not be zero")?,
            ..HostConfig::default()
        };
        let opened = open::open(info, config)?;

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
        let (set_tx, set_rx) = ring(SET_CAPACITY);
        let (echo_tx, echo_rx) = ring(ECHO_CAPACITY);
        let stale = Arc::new(AtomicBool::new(false));
        let processor = InsertProcessor::new(plugin, controller.params().len(), set_rx, echo_tx, Arc::clone(&stale));
        let control = InsertControl::new(controller, layout, set_tx, echo_rx, stale);
        Ok((processor, control))
    }
}
