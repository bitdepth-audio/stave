//! `LoadedPlugin::split` — one loaded VST3 as its two halves: the
//! processor for the audio thread, the controller for the main thread.

use std::collections::HashMap;
use std::sync::{atomic::AtomicUsize, Arc};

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
        // Load already refused a malformed declaration, so an error here
        // can't happen; `None` is a plugin that declares none.
        let controls = self
            .core
            .controller
            .as_ref()
            .and_then(|c| c.handle().controls().ok().flatten().cloned());
        let ids: Arc<[u32]> = params.iter().map(|p| p.id.0).collect();
        let index_of: HashMap<u32, u32> = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i as u32))
            .collect();
        let reported = Arc::new(Reported::new(self.core.latency(), self.core.tail()));
        // Reserve host buffers once. Only active buses enter each process
        // call, so a normal stereo project leaves auxiliary DSP buses off.
        let capacity = self.info.stereo_output_buses.len().min(16);
        let resizable = self.layout.is_instrument()
            && self.info.event_inputs
            && capacity > 1
            && self.io.out_buses.len() <= capacity;
        let stereo_buses = resizable.then(|| Arc::new(AtomicUsize::new(self.io.out_buses.len())));
        let LoadedPlugin {
            layout,
            mut io,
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
        let midi = core
            .controller
            .as_ref()
            .map_or_else(MidiMap::empty, |c| unsafe {
                MidiMap::query(c.com(), core.component.com())
            });
        if resizable && io.out_buses.len() < capacity {
            io = super::loaded::Io::new(
                &crate::instance::Layout {
                    outputs: 2 * capacity,
                    ..layout
                },
                capacity,
            );
        }
        let core = Arc::new(core);
        let processor = Vst3Processor {
            core: Arc::clone(&core),
            layout,
            io,
            stereo_buses: stereo_buses.clone(),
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
            stereo_buses,
            capacity,
        };
        let controller = match controls {
            Some(controls) => Controller::new_with_controls(name, params, controls, Box::new(port)),
            None => Controller::new(name, params, Box::new(port)),
        };
        (processor, controller)
    }
}
