//! Opening a catalog entry through stave-host.

use stave_host::config::HostConfig;
use stave_host::opened::Opened;
use stave_host::plugin::ara::BindHook;
use stave_host::plugin::{HostError, LoadedPlugin};

use crate::{Format, PluginId, PluginInfo};

/// `info`'s plugin, opened at `config`: a bundle by its path (one class
/// of it by its class id), an Audio Unit by its component triple in the
/// system registry. With `buses`, a VST3's first that many outputs open
/// as independent stereo pairs.
pub fn open(info: &PluginInfo, config: HostConfig, buses: Option<usize>) -> Result<Opened, String> {
    let vst3 = |opened: Result<LoadedPlugin, HostError>| match opened {
        Ok(plugin) => Ok(Opened::Plugin(Box::new(plugin))),
        Err(e) => Err(chain(&e)),
    };
    match (&info.id, buses) {
        (PluginId::Bundle(path), None) => Opened::open(path, config).map_err(|e| chain(&e)),
        (PluginId::Bundle(path), Some(buses)) if info.format == Format::Vst3 => {
            vst3(LoadedPlugin::open_stereo_outputs(path, config, buses))
        }
        (PluginId::Vst3Class(path, class), None) => {
            vst3(LoadedPlugin::open_class(path, config, class.0))
        }
        (PluginId::Vst3Class(path, class), Some(buses)) => vst3(
            LoadedPlugin::open_class_stereo_outputs(path, config, buses, class.0),
        ),
        (PluginId::AudioUnit(codes), None) => open_au(codes, config),
        (_, Some(_)) => Err("Independent output buses require a VST3 plugin".into()),
    }
}

/// As [`open`], offering a VST3's component to `bind` if it speaks ARA 2
/// (other formats open as usual: ARA reaches them through VST3 only).
pub fn open_ara(
    info: &PluginInfo,
    config: HostConfig,
    buses: Option<usize>,
    bind: BindHook<'_>,
) -> Result<Opened, String> {
    let vst3 = |opened: Result<LoadedPlugin, HostError>| match opened {
        Ok(plugin) => Ok(Opened::Plugin(Box::new(plugin))),
        Err(e) => Err(chain(&e)),
    };
    match &info.id {
        PluginId::Bundle(path) if info.format == Format::Vst3 => {
            vst3(LoadedPlugin::open_ara(path, config, buses, None, bind))
        }
        PluginId::Vst3Class(path, class) => vst3(LoadedPlugin::open_ara(
            path,
            config,
            buses,
            Some(class.0),
            bind,
        )),
        _ => open(info, config, buses),
    }
}

#[cfg(target_os = "macos")]
fn open_au(codes: &[String; 3], config: HostConfig) -> Result<Opened, String> {
    use stave_host::au::{components, AuInstance};
    let component = components()
        .into_iter()
        .find(|c| &c.codes == codes)
        .ok_or_else(|| format!("no Audio Unit {} is registered", codes.join("/")))?;
    AuInstance::open_component(component, config)
        .map(|a| Opened::AudioUnit(Box::new(a)))
        .map_err(|e| chain(&e))
}

#[cfg(not(target_os = "macos"))]
fn open_au(_: &[String; 3], _: HostConfig) -> Result<Opened, String> {
    Err("Audio Units are hosted on macOS only".into())
}

/// An error and its sources, outermost first.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        text.push_str(": ");
        text.push_str(&s.to_string());
        source = s.source();
    }
    text
}
