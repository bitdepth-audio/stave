//! The `clap.state` extension, backed by the param table.

use super::*;

pub(super) unsafe extern "C" fn preset_load<P: ClapExport>(
    plugin: *const sys::ClapPlugin,
    location_kind: u32,
    location: *const c_char,
    load_key: *const c_char,
) -> bool {
    // SAFETY: clap.h gives a live plugin and nullable C strings.
    let inst = unsafe { Instance::<P>::from_plugin_ptr(plugin) };
    // SAFETY: location and load_key are host-owned nullable C strings.
    let location = unsafe { in_text(location, "preset location") };
    // SAFETY: load_key has the same nullable host string contract.
    let key = unsafe { in_text(load_key, "preset load key") };
    let reported_location = location.as_ref().map_or(ptr::null(), |s| s.as_ptr());
    let reported_key = key.as_ref().map_or(ptr::null(), |s| s.as_ptr());
    let ok = inst.call("preset-load.from_location", || {
        match location_kind {
            sys::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN => {
                let key = key.map_err(|_| CallError::NullArgument("preset load key"))?;
                let index = key
                    .to_str()
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or(CallError::IndexOutOfRange(-1))?;
                if index >= inst.presets.len() {
                    return Err(CallError::IndexOutOfRange(index as i64));
                }
                controller_of(inst).apply_preset(index);
            }
            sys::CLAP_PRESET_DISCOVERY_LOCATION_FILE => {
                let path = location.map_err(|_| CallError::NullArgument("preset location"))?;
                let path = path.to_str().map_err(|_| CallError::StreamRead)?;
                let bytes = std::fs::read(path).map_err(|_| CallError::StreamRead)?;
                let preset =
                    stave_preset::VstPreset::parse(&bytes).map_err(|_| CallError::StreamRead)?;
                let Some(class_id) = P::VST3_CLASS_ID else {
                    return Err(CallError::NullArgument("VST3 class id"));
                };
                if !preset
                    .class_id
                    .same(&stave_preset::ClassId::from_tuid(class_id))
                {
                    return Err(CallError::NullArgument("preset class id"));
                }
                let state = preset.component().ok_or(CallError::StreamRead)?;
                wrapper_state::load(state, &inst.plugin, inst.params.as_ref(), &inst.state_store)?;
            }
            _ => return Err(CallError::NullArgument("preset location kind")),
        }
        if let Some(host) = inst.host {
            host.rescan_param_values();
            host.preset_loaded(location_kind, reported_location, reported_key);
        }
        Ok(())
    });
    if !ok {
        if let Some(host) = inst.host {
            host.preset_error(
                location_kind,
                reported_location,
                reported_key,
                c"preset could not be loaded",
            );
        }
    }
    ok
}

pub(super) unsafe extern "C" fn state_save<P: ClapExport>(
    plugin: *const sys::ClapPlugin,
    stream: *const sys::ClapOstream,
) -> bool {
    // SAFETY: host contract (see `host`).
    let (inst, stream) = unsafe {
        (
            Instance::<P>::from_plugin_ptr(plugin),
            OutputStream::new(stream),
        )
    };
    inst.call("state.save", || {
        let result = stream.and_then(|stream| {
            stream.write_all(&wrapper_state::save(
                &inst.plugin,
                inst.params.as_ref(),
                &inst.state_store,
                &inst.diagnostics,
            ))
        });
        result
    })
}

pub(super) unsafe extern "C" fn state_load<P: ClapExport>(
    plugin: *const sys::ClapPlugin,
    stream: *const sys::ClapIstream,
) -> bool {
    // SAFETY: host contract (see `host`).
    let (inst, stream) = unsafe {
        (
            Instance::<P>::from_plugin_ptr(plugin),
            InputStream::new(stream),
        )
    };
    inst.call("state.load", || {
        let result = stream.and_then(|stream| {
            wrapper_state::load(
                &stream.read_to_end(MAX_STATE_BYTES)?,
                &inst.plugin,
                inst.params.as_ref(),
                &inst.state_store,
            )
        });
        inst.diagnostics
            .event(stave_core::telemetry::Event::Restore(result.is_ok()));
        // The values just changed under the host: it must re-read them
        // (clap ext/state.h, ext/params.h).
        if result.is_ok() {
            if let Some(host) = inst.host {
                host.rescan_param_values();
            }
        }
        result
    })
}
