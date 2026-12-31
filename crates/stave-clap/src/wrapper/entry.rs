//! `clap_entry` and the plugin factory.

use super::*;

/// # Safety
/// Called by the CLAP host under the clap.h entry/factory contract.
pub unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}

/// # Safety
/// Called by the CLAP host under the clap.h entry/factory contract.
pub unsafe extern "C" fn entry_deinit() {}

/// # Safety
/// Called by the CLAP host under the clap.h entry/factory contract.
pub unsafe extern "C" fn entry_get_factory<P: ClapExport>(
    factory_id: *const c_char,
) -> *const c_void {
    // SAFETY: clap.h: null or a nul-terminated id.
    let requested = unsafe { in_text(factory_id, "factory_id") };
    ffi_entry::<P, _>(ptr::null, || {
        if requested
            .as_ref()
            .is_ok_and(|id| **id == sys::CLAP_PLUGIN_FACTORY_ID)
        {
            factory::<P>() as *const sys::ClapPluginFactory as *const c_void
        } else if requested
            .as_ref()
            .is_ok_and(|id| **id == sys::CLAP_PRESET_DISCOVERY_FACTORY_ID)
        {
            preset_discovery_factory::<P>() as *const sys::ClapPresetDiscoveryFactory
                as *const c_void
        } else {
            ptr::null()
        }
    })
}

pub(crate) fn preset_discovery_factory<P: ClapExport>() -> &'static sys::ClapPresetDiscoveryFactory
{
    const {
        &sys::ClapPresetDiscoveryFactory {
            count: Some(preset_factory_count),
            get_descriptor: Some(preset_factory_descriptor::<P>),
            create: Some(preset_factory_create::<P>),
        }
    }
}

pub(crate) const fn preset_provider_descriptor<P: ClapExport>(
) -> &'static sys::ClapPresetDiscoveryProviderDescriptor {
    const {
        &sys::ClapPresetDiscoveryProviderDescriptor {
            clap_version: sys::CLAP_VERSION,
            id: const { &CText::<256>::new(P::INFO.id) }.as_ptr(),
            name: const { &CText::<256>::new(P::INFO.name) }.as_ptr(),
            vendor: const { &CText::<256>::new(P::INFO.vendor) }.as_ptr(),
        }
    }
}

fn preset_provider<P: ClapExport>() -> &'static sys::ClapPresetDiscoveryProvider {
    const {
        &sys::ClapPresetDiscoveryProvider {
            desc: preset_provider_descriptor::<P>() as *const _,
            provider_data: ptr::null_mut(),
            init: Some(preset_provider_init),
            destroy: Some(preset_provider_destroy),
            get_metadata: Some(preset_provider_metadata::<P>),
            get_extension: None,
        }
    }
}

unsafe extern "C" fn preset_factory_count(_: *const sys::ClapPresetDiscoveryFactory) -> u32 {
    1
}

unsafe extern "C" fn preset_factory_descriptor<P: ClapExport>(
    _: *const sys::ClapPresetDiscoveryFactory,
    index: u32,
) -> *const sys::ClapPresetDiscoveryProviderDescriptor {
    if index == 0 {
        preset_provider_descriptor::<P>()
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn preset_factory_create<P: ClapExport>(
    _: *const sys::ClapPresetDiscoveryFactory,
    indexer: *const sys::ClapPresetDiscoveryIndexer,
    provider_id: *const c_char,
) -> *const sys::ClapPresetDiscoveryProvider {
    if indexer.is_null() {
        return ptr::null();
    }
    // SAFETY: clap.h gives a nul-terminated provider id.
    let id = unsafe { in_text(provider_id, "provider_id") };
    if !id.is_ok_and(|id| id.to_bytes() == P::INFO.id.as_bytes()) {
        return ptr::null();
    }
    // Discovery runs off the audio thread. Preset declarations are copied
    // by the indexer during each call.
    let plugin = P::new(&stave_core::Telemetry::new());
    // SAFETY: indexer is non-null and valid for this factory call.
    let Some(declare) = (unsafe { (*indexer).declare_location }) else {
        return ptr::null();
    };
    for (index, preset) in plugin.presets().iter().enumerate() {
        let Ok(name) = std::ffi::CString::new(preset.name) else {
            continue;
        };
        let location = index.to_string();
        let Ok(location) = std::ffi::CString::new(location) else {
            continue;
        };
        let decl = sys::ClapPresetDiscoveryLocation {
            flags: 1,
            name: name.as_ptr(),
            kind: sys::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
            location: location.as_ptr(),
        };
        // SAFETY: indexer is live for this call and copies declarations.
        if !unsafe { declare(indexer, &decl) } {
            return ptr::null();
        }
    }
    if P::VST3_CLASS_ID.is_some() {
        // SAFETY: indexer is non-null and valid for this factory call.
        if let Some(declare_filetype) = unsafe { (*indexer).declare_filetype } {
            let filetype = sys::ClapPresetDiscoveryFiletype {
                name: c"VST3 preset".as_ptr(),
                description: c"VST3 preset file".as_ptr(),
                file_extension: c"vstpreset".as_ptr(),
            };
            // SAFETY: indexer owns this callback; filetype is valid for this call.
            if !unsafe {
                declare_filetype(
                    indexer,
                    &filetype as *const sys::ClapPresetDiscoveryFiletype as *const c_void,
                )
            } {
                return ptr::null();
            }
        }
        // SAFETY: indexer is non-null and valid for this factory call.
        let declare_user = unsafe { (*indexer).declare_location };
        if let (Some(declare), Some(folder)) = (declare_user, user_vst3_preset_folder()) {
            let Ok(name) = std::ffi::CString::new("VST3 user presets") else {
                return ptr::null();
            };
            let Ok(location) = std::ffi::CString::new(folder.to_string_lossy().as_bytes()) else {
                return ptr::null();
            };
            let decl = sys::ClapPresetDiscoveryLocation {
                flags: 1 << 1,
                name: name.as_ptr(),
                kind: sys::CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                location: location.as_ptr(),
            };
            // SAFETY: indexer copies the location during this call.
            if !unsafe { declare(indexer, &decl) } {
                return ptr::null();
            }
        }
    }
    preset_provider::<P>()
}

fn user_vst3_preset_folder() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    let root = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    #[cfg(target_os = "windows")]
    let root = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let root = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    #[cfg(target_os = "macos")]
    let folder = root.join("Library/Audio/Presets");
    #[cfg(target_os = "windows")]
    let folder = root.join("Documents/VST3 Presets");
    #[cfg(all(unix, not(target_os = "macos")))]
    let folder = root.join(".vst3/presets");
    Some(folder)
}

unsafe extern "C" fn preset_provider_init(_: *const sys::ClapPresetDiscoveryProvider) -> bool {
    true
}
unsafe extern "C" fn preset_provider_destroy(_: *const sys::ClapPresetDiscoveryProvider) {}

unsafe extern "C" fn preset_provider_metadata<P: ClapExport>(
    _: *const sys::ClapPresetDiscoveryProvider,
    kind: u32,
    location: *const c_char,
    receiver: *const sys::ClapPresetDiscoveryMetadataReceiver,
) -> bool {
    if receiver.is_null() {
        return false;
    }
    // SAFETY: clap.h gives a nul-terminated location and live receiver.
    let Ok(location) = (unsafe { in_text(location, "preset location") }) else {
        return false;
    };
    let (name, key) = if kind == sys::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN {
        let Some(index) = location.to_str().ok().and_then(|s| s.parse::<usize>().ok()) else {
            return false;
        };
        let plugin = P::new(&stave_core::Telemetry::new());
        let presets = plugin.presets();
        let Some(preset) = presets.get(index) else {
            return false;
        };
        let Ok(name) = std::ffi::CString::new(preset.name) else {
            return false;
        };
        let Ok(key) = std::ffi::CString::new(index.to_string()) else {
            return false;
        };
        (name, key)
    } else if kind == sys::CLAP_PRESET_DISCOVERY_LOCATION_FILE {
        let Some(path) = location.to_str().ok() else {
            return false;
        };
        let Ok(bytes) = std::fs::read(path) else {
            return false;
        };
        let Ok(preset) = stave_preset::VstPreset::parse(&bytes) else {
            return false;
        };
        let Some(class_id) = P::VST3_CLASS_ID else {
            return false;
        };
        if !preset
            .class_id
            .same(&stave_preset::ClassId::from_tuid(class_id))
        {
            return false;
        }
        let name = preset
            .info()
            .and_then(Result::ok)
            .and_then(|info| info.name)
            .or_else(|| {
                std::path::Path::new(path)
                    .file_stem()?
                    .to_str()
                    .map(str::to_owned)
            });
        let Some(name) = name else {
            return false;
        };
        let Ok(name) = std::ffi::CString::new(name) else {
            return false;
        };
        let Ok(key) = std::ffi::CString::new(location.to_bytes()) else {
            return false;
        };
        (name, key)
    } else {
        return false;
    };
    // SAFETY: receiver is valid for this call; strings remain live through it.
    let Some(begin) = (unsafe { (*receiver).begin_preset }) else {
        return false;
    };
    // SAFETY: receiver is live and name/key are nul-terminated for the call.
    unsafe { begin(receiver, name.as_ptr(), key.as_ptr()) }
}

// ===========================================================================
// Factory vtable
// ===========================================================================

/// # Safety
/// Called by the CLAP host under the clap.h entry/factory contract.
pub unsafe extern "C" fn factory_get_plugin_count<P: ClapExport>(
    _factory: *const sys::ClapPluginFactory,
) -> u32 {
    1
}

/// # Safety
/// Called by the CLAP host under the clap.h entry/factory contract.
pub unsafe extern "C" fn factory_get_plugin_descriptor<P: ClapExport>(
    _factory: *const sys::ClapPluginFactory,
    index: u32,
) -> *const sys::ClapPluginDescriptor {
    ffi_entry::<P, _>(ptr::null, || {
        if index == 0 {
            descriptor::<P>() as *const _
        } else {
            ptr::null()
        }
    })
}

/// # Safety
/// Called by the CLAP host under the clap.h entry/factory contract.
pub unsafe extern "C" fn factory_create_plugin<P: ClapExport>(
    _factory: *const sys::ClapPluginFactory,
    host: *const sys::ClapHost,
    plugin_id: *const c_char,
) -> *const sys::ClapPlugin {
    // SAFETY: clap.h: null or a nul-terminated id.
    let requested = unsafe { in_text(plugin_id, "plugin_id") };
    if requested.ok().map(CStr::to_bytes) != Some(P::INFO.id.as_bytes()) {
        return ptr::null();
    }
    // `P::new()` and the author hooks below are plugin code. On a panic
    // the partly built values drop during the unwind and the host gets
    // null.
    // SAFETY: clap.h: `host` is null or outlives the instance.
    ffi_entry::<P, _>(ptr::null, || unsafe { create_plugin::<P>(host) })
}

/// # Safety
/// `host` is null or a `clap_host` that outlives the instance.
unsafe fn create_plugin<P: ClapExport>(host: *const sys::ClapHost) -> *const sys::ClapPlugin {
    // Telemetry exists before the plugin so it can be attached right
    // after construction; the wrapper's I/O taps read the floor until
    // audio runs, so a face's meter rails draw from the first frame.
    let telemetry = Telemetry::new();
    let taps = WrapperTaps::new(&telemetry);
    let floor = [WrapperTaps::FLOOR_DB; 3];
    taps.publish_peaks(floor, floor);

    let plugin_obj = P::new(&telemetry);
    let params = plugin_obj.params();
    if let Err(e) = params.validate() {
        Diagnostics::new(&P::INFO).log.write(
            stave_core::diagnostics::Severity::PluginMisbehaving,
            &format_args!("param table invalid: {e}"),
        );
        debug_assert!(false, "param table invalid: {e}");
        return ptr::null();
    }

    let (face, presets) = (plugin_obj.face(), plugin_obj.presets());
    let diagnostics = Diagnostics::new(&P::INFO);
    diagnostics.watch(&telemetry);
    let instance = Box::new(Instance::<P> {
        clap_plugin: sys::ClapPlugin {
            desc: descriptor::<P>(),
            plugin_data: ptr::null_mut(),
            init: Some(plugin_init::<P>),
            destroy: Some(plugin_destroy::<P>),
            activate: Some(plugin_activate::<P>),
            deactivate: Some(plugin_deactivate::<P>),
            start_processing: Some(plugin_start_processing),
            stop_processing: Some(plugin_stop_processing::<P>),
            reset: Some(plugin_reset::<P>),
            process: Some(plugin_process::<P>),
            get_extension: Some(plugin_get_extension::<P>),
            on_main_thread: Some(plugin_on_main_thread::<P>),
        },
        audio_ports_vtable: sys::ClapPluginAudioPorts {
            count: Some(ports::audio_ports_count::<P>),
            get: Some(ports::audio_ports_get::<P>),
        },
        audio_ports_config_vtable: sys::ClapPluginAudioPortsConfig {
            count: Some(ports::config_count::<P>),
            get: Some(ports::config_get::<P>),
            select: Some(ports::config_select::<P>),
        },
        config: core::sync::atomic::AtomicUsize::new(0),
        params_vtable: sys::ClapPluginParams {
            count: Some(params_count::<P>),
            get_info: Some(params_get_info::<P>),
            get_value: Some(params_get_value::<P>),
            value_to_text: Some(params_value_to_text::<P>),
            text_to_value: Some(params_text_to_value::<P>),
            flush: Some(params_flush::<P>),
        },
        state_vtable: sys::ClapPluginState {
            save: Some(state_save::<P>),
            load: Some(state_load::<P>),
        },
        preset_load_vtable: sys::ClapPluginPresetLoad {
            from_location: Some(preset_load::<P>),
        },
        tail_vtable: sys::ClapPluginTail {
            get: Some(tail_get::<P>),
        },
        latency_vtable: sys::ClapPluginLatency {
            get: Some(latency_get::<P>),
        },
        bypass_id: (0..params.count())
            .filter_map(|i| params.by_index(i))
            .find(|p| p.meta().flags.bypass)
            .map(|p| p.meta().id),
        tail: core::sync::atomic::AtomicU32::new(0),
        shared: SharedState::new(44_100.0),
        plugin: PluginCell::new(plugin_obj),
        params,
        state_store: std::sync::Mutex::new(StateStore::default()),
        gestures: Arc::new(GestureQueue::new()),
        gui_vtable: gui_vtable::<P>(),
        #[cfg(all(unix, not(target_os = "macos")))]
        timer_vtable: sys::ClapPluginTimerSupport {
            on_timer: Some(run_loop::on_timer::<P>),
        },
        #[cfg(all(unix, not(target_os = "macos")))]
        fd_vtable: sys::ClapPluginPosixFdSupport {
            on_fd: Some(run_loop::on_fd::<P>),
        },
        #[cfg(all(unix, not(target_os = "macos")))]
        run_loop: core::cell::Cell::new(None),
        note_ports_vtable: sys::ClapPluginNotePorts {
            count: Some(ports::note_ports_count::<P>),
            get: Some(ports::note_ports_get::<P>),
        },
        face,
        presets,
        editor: MainThreadCell::new(None),
        telemetry,
        taps,
        // SAFETY: clap.h: the host outlives the instances it creates.
        host: unsafe { Host::new(host) },
        diagnostics,
        guard: PanicGuard::default(),
    });

    // plugin_data points back at the whole Instance so the vtable funcs can
    // recover &Instance — though we actually use the `clap_plugin` ptr
    // identity since Instance is repr(C) with clap_plugin first.
    let raw = Box::into_raw(instance);
    // SAFETY: `raw` is the live, unshared allocation just made.
    unsafe {
        (*raw).clap_plugin.plugin_data = raw as *mut c_void;
    }
    // Cast the WHOLE-allocation pointer (same address — clap_plugin is
    // the first repr(C) field). Returning `&(*raw).clap_plugin as *const _`
    // would narrow provenance to the first field and make every later
    // `&Instance` reconstruction UB (caught by Miri on the ABI test).
    raw.cast::<sys::ClapPlugin>()
}
