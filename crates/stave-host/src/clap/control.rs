//! `ClapPort` — a CLAP plugin's main-thread half: the plugin instance
//! itself (clack keeps it off other threads), its `params` values and
//! text, its `state`, its `latency`, its `preset-load`, and the requests it made through
//! the host (`request_callback`, `request_restart`, `params.rescan`).

use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::sync::Arc;

use clack_extensions::latency::PluginLatency;
use clack_extensions::params::PluginParams;
use clack_extensions::preset_discovery::preset_data::Location;
use clack_extensions::preset_discovery::PluginPresetLoad;
use clack_extensions::state::PluginState;
use clack_host::prelude::*;

use super::host::{Flags, StaveClapHost};
use crate::instance::StateError;
use crate::realtime::{ControlPort, EditorOwner, Notices, ParamInfo, Reported};

/// A CLAP plugin's main-thread half (see the module).
pub struct ClapPort {
    pub(super) instance: PluginInstance<StaveClapHost>,
    pub(super) ids: Arc<[Option<ClapId>]>,
    pub(super) params_ext: Option<PluginParams>,
    pub(super) latency_ext: Option<PluginLatency>,
    pub(super) state_ext: Option<PluginState>,
    pub(super) preset_load_ext: Option<PluginPresetLoad>,
    pub(super) reported: Arc<Reported>,
}

impl ClapPort {
    /// Make the calling thread the plugin's main thread (`thread-check`).
    pub(super) fn claim_main(&self) {
        self.instance.access_shared_handler(|s| s.main.claim());
    }

    /// `latency.get` (main thread, while active).
    pub(super) fn query_latency(&mut self) -> u32 {
        self.latency_ext
            .map_or(0, |ext| ext.get(&mut self.instance.plugin_handle()))
    }

    /// `preset-load.from_location` for a preset file: `None` when the
    /// plugin has no `preset-load`; otherwise the load, or the reason the
    /// plugin gave (`on_error`) for refusing it.
    pub(super) fn load_preset_file(&mut self, path: &CStr) -> Option<Result<(), String>> {
        let ext = self.preset_load_ext?;
        self.instance.access_handler_mut(|h| h.preset_error = None);
        let loaded = ext.load_from_location(
            &mut self.instance.plugin_handle(),
            Location::File { path },
            None,
        );
        let reason = self.instance.access_handler_mut(|h| h.preset_error.take());
        Some(match (loaded, reason) {
            (Ok(()), _) => Ok(()),
            (Err(_), Some(reason)) => Err(reason),
            (Err(e), None) => Err(e.to_string()),
        })
    }

    fn id(&self, index: u32) -> Option<ClapId> {
        self.ids.get(index as usize).copied().flatten()
    }

    fn flag(&self, pick: impl Fn(&Flags) -> &std::sync::atomic::AtomicBool) -> bool {
        self.instance
            .access_shared_handler(|s| Flags::take(pick(&s.flags)))
    }
}

impl ControlPort for ClapPort {
    fn value(&mut self, index: u32, info: &ParamInfo) -> f64 {
        let (Some(ext), Some(id)) = (self.params_ext, self.id(index)) else {
            return info.default;
        };
        ext.get_value(&mut self.instance.plugin_handle(), id)
            .unwrap_or(info.default)
    }

    fn display(&mut self, index: u32, info: &ParamInfo, normalized: f64) -> Option<String> {
        let (ext, id) = (self.params_ext?, self.id(index)?);
        let mut buf = [MaybeUninit::<u8>::uninit(); 256];
        let text = ext
            .value_to_text(
                &mut self.instance.plugin_handle(),
                id,
                info.linear_plain(normalized),
                &mut buf,
            )
            .ok()?;
        Some(String::from_utf8_lossy(text).into_owned())
    }

    fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
        let ext = self.state_ext.ok_or(StateError::Unsupported)?;
        let mut bytes = Vec::new();
        ext.save(&mut self.instance.plugin_handle(), &mut bytes)
            .map_err(|_| StateError::Refused {
                call: "state.save",
                result: 0,
            })?;
        Ok(bytes)
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
        let ext = self.state_ext.ok_or(StateError::Unsupported)?;
        ext.load(
            &mut self.instance.plugin_handle(),
            &mut std::io::Cursor::new(bytes),
        )
        .map_err(|_| StateError::Unreadable { bytes: bytes.len() })
    }

    /// Runs `on_main_thread` if the plugin asked, re-reads latency if it
    /// said it changed, and reports every flag since the last poll.
    fn poll(&mut self) -> Notices {
        if self.flag(|f| &f.callback) {
            self.instance.call_on_main_thread_callback();
        }
        let latency_flag = self.flag(|f| &f.latency);
        let latency = self.query_latency();
        Notices {
            latency_changed: self.reported.set_latency(latency) || latency_flag,
            tail_changed: self.flag(|f| &f.tail_notice),
            params_changed: self.flag(|f| &f.params),
            restart_requested: self.flag(|f| &f.restart),
        }
    }

    fn editor_owner(&self) -> Option<EditorOwner> {
        Some(EditorOwner::Clap(self.instance.raw_instance()))
    }
}
