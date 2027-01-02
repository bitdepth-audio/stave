//! `Vst3Core` — the plugin's COM objects and the module that holds their
//! code, torn down in spec order: setProcessing(false), setActive(false),
//! disconnect, terminate + release the controller, release the
//! component handler, then the component, then the factory, then
//! `bundleExit` and dlclose (the `Drop` body, then the field order).
//!
//! A [`LoadedPlugin`](super::LoadedPlugin) owns one; a split plugin's two
//! halves share one (`Arc`), and whichever half drops last tears it down.

use std::sync::atomic::{AtomicBool, Ordering};

use stave_vst3_sys::{IAudioProcessorVtbl, IComponentVtbl, K_OUT_OF_MEMORY, K_RESULT_OK};

use crate::instance::{StateError, Tail};

use super::com::component_handler::ComponentHandler;
use super::com::connection::Connection;
use super::com::stream::StreamHandle;
use super::com::{Com, Initialized};
use super::controller::Controller;
use super::factory::Factory;
use super::module::Module;

pub(crate) struct Vst3Core {
    pub active: AtomicBool,
    pub processing: AtomicBool,
    // ---- dropped in declaration order (= teardown order).
    pub _connection: Option<Connection>,
    pub controller: Option<Controller>,
    /// The host object the controller reports edits and restarts to,
    /// installed at split time; outlives the controller that points at it.
    pub handler: Option<Box<ComponentHandler>>,
    pub processor: Com<IAudioProcessorVtbl>,
    pub component: Initialized<IComponentVtbl>,
    pub _factory: Factory,
    pub _module: Module,
}

// SAFETY: the core is plain pointers to the plugin's heap objects. A split
// plugin shares it between its two halves, and each half calls only the
// methods its thread may call under the VST3 contract: the processor half
// `IAudioProcessor::process` (audio thread), the controller half every
// `IEditController`/`IComponent` method (main thread). Teardown runs once,
// in `Drop`, when the last half lets go.
unsafe impl Send for Vst3Core {}
// SAFETY: as above — shared access never calls one method from two
// threads at once.
unsafe impl Sync for Vst3Core {}

impl Vst3Core {
    /// These lifecycle changes run on the control thread with processing suspended.
    pub fn set_active(&self, active: bool) -> Result<(), super::HostError> {
        if self.active.load(Ordering::Relaxed) == active {
            return Ok(());
        }
        let c = &self.component;
        // SAFETY: live component, called from its control thread.
        let result = unsafe { (c.vtbl().set_active)(c.as_ptr(), u8::from(active)) };
        if result != K_RESULT_OK {
            return Err(super::HostError::call("setActive")(result));
        }
        self.active.store(active, Ordering::Relaxed);
        Ok(())
    }

    pub fn set_processing(&self, processing: bool) -> Result<(), super::HostError> {
        if self.processing.load(Ordering::Relaxed) == processing {
            return Ok(());
        }
        let p = &self.processor;
        // SAFETY: live processor with no process call in flight.
        let result = unsafe { (p.vtbl().set_processing)(p.as_ptr(), u8::from(processing)) };
        if result != K_RESULT_OK && result != stave_vst3_sys::K_NOT_IMPLEMENTED {
            return Err(super::HostError::call("setProcessing")(result));
        }
        self.processing.store(processing, Ordering::Relaxed);
        Ok(())
    }

    /// The object that creates the plugin's editor view: the controller
    /// (the separate one for split plugins), else the single-object
    /// component. Borrowed: valid while this core lives.
    pub fn editor_owner(&self) -> *mut stave_vst3_sys::FUnknown {
        self.controller
            .as_ref()
            .map_or(self.component.as_ptr(), |c| c.com().as_ptr())
    }

    /// `IAudioProcessor::getLatencySamples` (a main-thread call).
    pub fn latency(&self) -> u32 {
        let p = &self.processor;
        // SAFETY: the object's own method, called on the live object `Com` holds.
        unsafe { (p.vtbl().get_latency_samples)(p.as_ptr()) }
    }

    /// `IAudioProcessor::getTailSamples` (a main-thread call).
    pub fn tail(&self) -> Tail {
        let p = &self.processor;
        // SAFETY: the object's own method, called on the live object `Com` holds.
        match unsafe { (p.vtbl().get_tail_samples)(p.as_ptr()) } {
            u32::MAX => Tail::Infinite,
            n => Tail::Samples(n),
        }
    }

    /// The component's state (`IComponent::getState`).
    pub fn save_state(&self) -> Result<Vec<u8>, StateError> {
        let s = StreamHandle::new(Vec::new());
        let c = &self.component;
        // SAFETY: the object's own method, called on the live object `Com` holds.
        match unsafe { (c.vtbl().get_state)(c.as_ptr(), s.as_funknown()) } {
            // A write past `MAX_STATE_BYTES` was refused: the bytes are
            // incomplete even if the plugin ignored the refusal.
            K_RESULT_OK if s.overflowed() => Err(StateError::Refused {
                call: "getState",
                result: K_OUT_OF_MEMORY,
            }),
            K_RESULT_OK => Ok(s.bytes()),
            result => Err(StateError::Refused {
                call: "getState",
                result,
            }),
        }
    }

    /// The edit controller's state (`IEditController::getState`).
    pub fn save_controller_state(&self) -> Result<Vec<u8>, StateError> {
        let Some(ctrl) = self.controller.as_ref() else {
            return Err(StateError::Unsupported);
        };
        let s = StreamHandle::new(Vec::new());
        let c = ctrl.com();
        // SAFETY: the live controller's own method, called on its control thread.
        match unsafe { (c.vtbl().get_state)(c.as_ptr(), s.as_funknown()) } {
            K_RESULT_OK if s.overflowed() => Err(StateError::Refused {
                call: "IEditController::getState",
                result: K_OUT_OF_MEMORY,
            }),
            K_RESULT_OK => Ok(s.bytes()),
            result => Err(StateError::Refused {
                call: "IEditController::getState",
                result,
            }),
        }
    }

    /// Restore the edit controller's state (`IEditController::setState`).
    pub fn load_controller_state(&self, bytes: &[u8]) -> Result<(), StateError> {
        let Some(ctrl) = self.controller.as_ref() else {
            return Err(StateError::Unsupported);
        };
        let s = StreamHandle::new(bytes.to_vec());
        let c = ctrl.com();
        // SAFETY: the live controller's own method, called on its control thread.
        let result = unsafe { (c.vtbl().set_state)(c.as_ptr(), s.as_funknown()) };
        if result == K_RESULT_OK {
            Ok(())
        } else {
            Err(StateError::Refused {
                call: "IEditController::setState",
                result,
            })
        }
    }

    /// Session-load semantics: the component takes the bytes, then a
    /// separate controller is told (`setComponentState`) so its values
    /// follow the DSP's.
    pub fn load_state(&self, bytes: &[u8]) -> Result<(), StateError> {
        let mut s = StreamHandle::new(bytes.to_vec());
        let c = &self.component;
        // SAFETY: the object's own method, called on the live object `Com` holds.
        let r = unsafe { (c.vtbl().set_state)(c.as_ptr(), s.as_funknown()) };
        if r != K_RESULT_OK {
            return Err(StateError::Refused {
                call: "setState",
                result: r,
            });
        }
        if let Some(ctrl) = self.controller.as_ref().filter(|c| c.is_separate()) {
            s.rewind();
            let com = ctrl.com();
            // SAFETY: the object's own method, called on the live object `Com` holds.
            unsafe { (com.vtbl().set_component_state)(com.as_ptr(), s.as_funknown()) };
        }
        Ok(())
    }
}

impl Drop for Vst3Core {
    fn drop(&mut self) {
        if let Some(c) = &self.controller {
            c.retire();
            if self.handler.is_some() {
                let com = c.com();
                // SAFETY: the controller's own method on the live object;
                // null detaches our handler before it is released.
                unsafe { (com.vtbl().set_component_handler)(com.as_ptr(), std::ptr::null_mut()) };
            }
        }
        // SAFETY: live objects; the flags record what succeeded.
        unsafe {
            if *self.processing.get_mut() {
                (self.processor.vtbl().set_processing)(self.processor.as_ptr(), 0);
            }
            if *self.active.get_mut() {
                (self.component.vtbl().set_active)(self.component.as_ptr(), 0);
            }
        }
        // Fields drop next, in declaration (= teardown) order.
    }
}
