//! Opening a catalog entry through stave-host.

use stave_host::config::HostConfig;
use stave_host::opened::Opened;

use crate::{PluginId, PluginInfo};

/// `info`'s plugin, opened at `config`: a bundle by its path, an Audio
/// Unit by its component triple in the system registry.
pub fn open(info: &PluginInfo, config: HostConfig) -> Result<Opened, String> {
    match &info.id {
        PluginId::Bundle(path) => Opened::open(path, config).map_err(|e| chain(&e)),
        PluginId::AudioUnit(codes) => open_au(codes, config),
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
