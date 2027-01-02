//! The `clap.state` extension, backed by the param table.

use std::ffi::CString;

use super::*;

/// `clap.preset-load`: a factory program by its index (a `PLUGIN`
/// location), or a `.vstpreset` file carrying this plugin's VST3 class
/// id (a `FILE` location). The host hears `loaded`, or `on_error` with
/// the reason; a refused preset changes nothing.
pub(super) unsafe extern "C" fn preset_load<P: ClapExport>(
    plugin: *const sys::ClapPlugin,
    location_kind: u32,
    location: *const c_char,
    load_key: *const c_char,
) -> bool {
    // SAFETY: clap.h gives a live plugin and nullable C strings.
    let inst = unsafe { Instance::<P>::from_plugin_ptr(plugin) };
    // SAFETY: location and load_key are host-owned nullable C strings.
    let (path, key) = unsafe {
        (
            in_text(location, "preset location"),
            in_text(load_key, "preset load key"),
        )
    };
    inst.guarded(
        "preset-load.from_location",
        || false,
        || {
            let loaded = match location_kind {
                sys::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN => {
                    load_program(inst, key.ok().and_then(|k| k.to_str().ok()))
                }
                sys::CLAP_PRESET_DISCOVERY_LOCATION_FILE => match path {
                    Ok(path) => load_file(inst, &path.to_string_lossy()),
                    Err(_) => Err("no preset file named".into()),
                },
                kind => Err(format!("unknown preset location kind {kind}")),
            };
            let Some(host) = inst.host else {
                return loaded.is_ok();
            };
            match loaded {
                Ok(()) => {
                    host.rescan_param_values();
                    host.preset_loaded(location_kind, location, load_key);
                    true
                }
                Err(reason) => {
                    let reason = CString::new(reason.replace('\0', " ")).unwrap_or_default();
                    host.preset_error(location_kind, location, load_key, &reason);
                    false
                }
            }
        },
    )
}

/// Factory program `key`: its values straight into the parameter table,
/// as a state load would, not as edits a host records.
fn load_program<P: ClapExport>(inst: &Instance<P>, key: Option<&str>) -> Result<(), String> {
    let index = key
        .and_then(|k| k.parse::<usize>().ok())
        .ok_or_else(|| format!("no factory preset with load key {key:?}"))?;
    let preset = inst.presets.get(index).ok_or_else(|| {
        format!(
            "no factory preset {index}: there are {}",
            inst.presets.len()
        )
    })?;
    for &(id, value) in &preset.values {
        if let Some(p) = inst.params.by_id(id) {
            let (lo, hi) = (p.denormalize(0.0), p.denormalize(1.0));
            p.set_value(value.clamp(lo.min(hi), lo.max(hi)));
        }
    }
    Ok(())
}

/// A `.vstpreset`'s `Comp` chunk through the plugin's state load, once
/// the file's class id is this plugin's.
fn load_file<P: ClapExport>(inst: &Instance<P>, path: &str) -> Result<(), String> {
    let class_id = P::VST3_CLASS_ID
        .map(stave_preset::ClassId::from_tuid)
        .ok_or("this plugin has no VST3 class id to match a .vstpreset against")?;
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let preset = stave_preset::VstPreset::parse(&bytes).map_err(|e| format!("{path}: {e}"))?;
    if !preset.class_id.same(&class_id) {
        return Err(format!(
            "{path} is for class id {}, not this plugin ({class_id})",
            preset.class_id
        ));
    }
    let state = preset
        .component()
        .ok_or_else(|| format!("{path} has no Comp chunk"))?;
    let loaded = wrapper_state::load(state, &inst.plugin, inst.params.as_ref(), &inst.state_store);
    inst.answer("preset-load.from_location", loaded)
        .then_some(())
        .ok_or_else(|| format!("{path}: the plugin refused its state"))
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
