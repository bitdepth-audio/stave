//! Registered Audio Units as catalog entries.

use super::PluginInfo;
#[cfg(target_os = "macos")]
use super::{Format, Kind, PluginId};

/// Every effect, music-effect and instrument Audio Unit the system's
/// component registry lists (it covers both Components folders and
/// Apple's built-in units), named as the registry names them. No unit
/// is instantiated.
#[cfg(target_os = "macos")]
pub fn infos() -> Vec<PluginInfo> {
    stave_host::au::components()
        .into_iter()
        .map(|c| PluginInfo {
            kind: if c.is_instrument() {
                Kind::Instrument
            } else {
                Kind::Effect
            },
            id: PluginId::AudioUnit(c.codes),
            name: c.name,
            vendor: c.manufacturer,
            format: Format::AudioUnit,
        })
        .collect()
}

/// Audio Units are a macOS format.
#[cfg(not(target_os = "macos"))]
pub fn infos() -> Vec<PluginInfo> {
    Vec::new()
}
