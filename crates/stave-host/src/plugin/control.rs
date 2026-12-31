//! `Vst3Port` — a split VST3's main-thread half: the edit controller
//! (values, tapers, display text), the component's state, and the
//! component handler's edits and restart requests. Every call here is
//! one the VST3 contract allows on the UI thread while the processor
//! runs.

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use stave_vst3_sys::{IEditControllerVtbl, K_RESULT_OK};

use super::com::utf16_z;
use super::com::Com;
use super::core::Vst3Core;
use crate::instance::StateError;
use crate::realtime::{ControlPort, EditorOwner, Notices, ParamInfo, Reported};

pub(super) struct Vst3Port {
    pub core: Arc<Vst3Core>,
    pub class: super::factory::ClassInfo,
    /// `ParamID` by index, and back.
    pub ids: Arc<[u32]>,
    pub index_of: HashMap<u32, u32>,
    pub reported: Arc<Reported>,
    pub stereo_buses: Option<Arc<AtomicUsize>>,
    pub capacity: usize,
}

impl Vst3Port {
    fn controller(&self) -> Option<&Com<IEditControllerVtbl>> {
        self.core.controller.as_ref().map(|c| c.com())
    }

    fn id(&self, index: u32) -> u32 {
        self.ids[index as usize]
    }
}

impl ControlPort for Vst3Port {
    fn value(&mut self, index: u32, info: &ParamInfo) -> f64 {
        let id = self.id(index);
        self.controller().map_or(info.default, |c| {
            // SAFETY: the controller's own methods on the live object.
            unsafe {
                let n = (c.vtbl().get_param_normalized)(c.as_ptr(), id);
                (c.vtbl().normalized_param_to_plain)(c.as_ptr(), id, n)
            }
        })
    }

    fn to_normalized(&mut self, index: u32, info: &ParamInfo, plain: f64) -> f64 {
        let id = self.id(index);
        self.controller().map_or_else(
            || info.linear_normalized(plain),
            // SAFETY: the controller's own method on the live object.
            |c| unsafe { (c.vtbl().plain_param_to_normalized)(c.as_ptr(), id, plain) },
        )
    }

    fn to_plain(&mut self, index: u32, info: &ParamInfo, normalized: f64) -> f64 {
        let id = self.id(index);
        self.controller().map_or_else(
            || info.linear_plain(normalized),
            // SAFETY: the controller's own method on the live object.
            |c| unsafe { (c.vtbl().normalized_param_to_plain)(c.as_ptr(), id, normalized) },
        )
    }

    fn display(&mut self, index: u32, _: &ParamInfo, normalized: f64) -> Option<String> {
        let id = self.id(index);
        let c = self.controller()?;
        let mut s = [0u16; 128];
        // SAFETY: the controller's own method on the live object; `s` is a
        // `String128`.
        let r = unsafe {
            (c.vtbl().get_param_string_by_value)(c.as_ptr(), id, normalized, s.as_mut_ptr())
        };
        (r == K_RESULT_OK).then(|| utf16_z(&s))
    }

    /// `setParamNormalized` on the edit controller: its copy (and any open
    /// editor) follows what the processor was sent.
    fn sync(&mut self, index: u32, _: &ParamInfo, normalized: f64) {
        let id = self.id(index);
        if let Some(c) = self.controller() {
            // SAFETY: the controller's own method on the live object.
            unsafe { (c.vtbl().set_param_normalized)(c.as_ptr(), id, normalized) };
        }
    }

    fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        self.core.save_state()
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        self.core.load_state(bytes)
    }

    fn save_preset(&mut self, path: &std::path::Path) -> Result<(), String> {
        use stave_preset::{ClassId, MetaInfo, VstPreset};
        let comp = self.core.save_state().map_err(|e| e.to_string())?;
        let cont = self
            .core
            .controller
            .as_ref()
            .map(|_| self.core.save_controller_state().map_err(|e| e.to_string()))
            .transpose()?;
        let id = ClassId::from_tuid(self.class.cid);
        let info = MetaInfo {
            name: Some(self.class.name.clone()),
            plugin_name: Some(self.class.name.clone()),
            ..MetaInfo::default()
        };
        let bytes = VstPreset::new(id, comp, cont, &info)
            .to_bytes()
            .map_err(|e| e.to_string())?;
        std::fs::write(path, bytes).map_err(|e| e.to_string())
    }

    fn load_preset(&mut self, path: &std::path::Path) -> Result<(), String> {
        use stave_preset::{vstw_wrap, ClassId, FxPreset, VstPreset};
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let expected = ClassId::from_tuid(self.class.cid);
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vstpreset"))
        {
            let preset = VstPreset::parse(&bytes).map_err(|e| e.to_string())?;
            if !preset.class_id.same(&expected) {
                return Err(format!(
                    "preset class id {} does not match {}",
                    preset.class_id, expected
                ));
            }
            self.core
                .load_state(preset.component().ok_or("preset has no Comp state")?)
                .map_err(|e| e.to_string())?;
            if let Some(cont) = preset.controller() {
                self.core
                    .load_controller_state(cont)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        } else {
            let fx = FxPreset::parse(&bytes).map_err(|e| e.to_string())?;
            if expected.vst2_id() != Some(fx.fx_id()) {
                return Err(format!(
                    "VST2 preset id {} does not match VST3 replacement {}",
                    fx.fx_id(),
                    expected
                ));
            }
            let wrapped = vstw_wrap(&bytes);
            self.core.load_state(&wrapped).map_err(|e| e.to_string())
        }
    }

    /// Restart flags from the component handler; latency and tail
    /// re-read (main-thread calls) into what the processor serves.
    fn poll(&mut self) -> Notices {
        let (latency_flag, params_changed) =
            self.core.handler.as_ref().map_or((false, false), |h| {
                (h.take_latency_changed(), h.take_params_changed())
            });
        // The flag only says "re-read": a change is a different value. Some
        // plugins raise it on every (re)activation, and a host that rebuilds
        // on the bare flag re-activates them again: a rebuild loop.
        let _ = latency_flag;
        let latency_changed = self.reported.set_latency(self.core.latency());
        let tail_changed = self.reported.set_tail(self.core.tail());
        Notices {
            latency_changed,
            tail_changed,
            params_changed,
            restart_requested: false,
        }
    }

    fn edits(&mut self, f: &mut dyn FnMut(u32, f64)) {
        let Some(h) = self.core.handler.as_ref() else {
            return;
        };
        while let Some((id, value)) = h.pop_edit() {
            if let Some(&index) = self.index_of.get(&id) {
                f(index, value);
            }
        }
    }

    unsafe fn reactivate(&mut self) -> Result<(), String> {
        let cycle = || -> Result<(), super::HostError> {
            self.core.set_processing(false)?;
            self.core.set_active(false)?;
            self.core.set_active(true)?;
            self.core.set_processing(true)
        };
        cycle().map_err(|e| e.to_string())?;
        // What it reports now is what it fixed at this activation.
        self.reported.set_latency(self.core.latency());
        Ok(())
    }

    unsafe fn reconfigure_stereo_outputs(&mut self, count: usize) -> Result<(), String> {
        let active = self
            .stereo_buses
            .as_ref()
            .ok_or("This instance does not have switchable stereo outputs")?;
        if !(1..=self.capacity).contains(&count) {
            return Err(format!("Choose 1 to {} stereo outputs", self.capacity));
        }
        let previous = active.load(Ordering::Acquire);
        if previous == count {
            return Ok(());
        }
        // The caller holds the stopped engine. No process call can overlap
        // the component's deactivation and reactivation.
        let configure = |buses| -> Result<(), super::HostError> {
            self.core.set_processing(false)?;
            self.core.set_active(false)?;
            super::buses::activate(&self.core.component, &self.core.processor, Some(buses))?;
            self.core.set_active(true)?;
            self.core.set_processing(true)
        };
        if let Err(error) = configure(count) {
            if previous > 0 {
                if let Err(rollback) = configure(previous) {
                    active.store(0, Ordering::Release);
                    return Err(format!(
                        "{error}. Could not reactivate the previous outputs: {rollback}"
                    ));
                }
            }
            return Err(error.to_string());
        }
        active.store(count, Ordering::Release);
        Ok(())
    }

    fn editor_owner(&self) -> Option<EditorOwner> {
        Some(EditorOwner::Vst3(self.core.editor_owner()))
    }
}
