//! `LoadedPlugin::split` — one loaded VST3 as its two halves: the
//! processor for the audio thread, the controller for the main thread.

use std::collections::HashMap;
use std::sync::Arc;

use super::com::component_handler::ComponentHandler;
use super::control::Vst3Port;
use super::loaded::{HostStats, LoadedPlugin};
use super::midi_map::MidiMap;
use super::processor::Vst3Processor;
use crate::realtime::{Controller, ParamInfo, Reported};

impl LoadedPlugin {
    /// The real-time half and the main-thread half of this plugin.
    ///
    /// The parameter list is read once here; its order is the index
    /// every [`ParamChange`](crate::realtime::ParamChange) uses. The
    /// controller's `IMidiMapping` is asked here too, once per channel
    /// and controller, and cached for the processor's expression. A host
    /// `IComponentHandler` is installed on the edit controller so its
    /// editor edits and restart requests reach the [`Controller`].
    pub fn split(self) -> (Vst3Processor, Controller) {
        let name = self.info.class.name.clone();
        let params: Vec<ParamInfo> = self
            .core
            .controller
            .as_ref()
            .map_or_else(Vec::new, |c| c.handle().params())
            .into_iter()
            .map(ParamInfo::from)
            .collect();
        let ids: Arc<[u32]> = params.iter().map(|p| p.id.0).collect();
        let index_of: HashMap<u32, u32> = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i as u32))
            .collect();
        let reported = Arc::new(Reported::new(self.core.latency(), self.core.tail()));
        let LoadedPlugin {
            layout,
            io,
            events,
            changes,
            transport,
            mut core,
            ..
        } = self;
        if let Some(c) = &core.controller {
            let handler = ComponentHandler::new(ids.len() * 4);
            let com = c.com();
            // SAFETY: the controller's own method on the live object; the
            // handler lives in the core, past the controller (field order).
            unsafe { (com.vtbl().set_component_handler)(com.as_ptr(), handler.as_funknown()) };
            core.handler = Some(handler);
        }
        // SAFETY: the live edit controller and component, on the main thread.
        let midi = core.controller.as_ref().map_or_else(MidiMap::empty, |c| unsafe { MidiMap::query(c.com(), core.component.com()) });
        let core = Arc::new(core);
        let processor = Vst3Processor {
            core: Arc::clone(&core),
            layout,
            io,
            events,
            changes,
            transport,
            ids: Arc::clone(&ids),
            midi,
            reported: Arc::clone(&reported),
            stats: HostStats::default(),
        };
        let port = Vst3Port {
            core,
            ids,
            index_of,
            reported,
        };
        (processor, Controller::new(name, params, Box::new(port)))
    }
}
