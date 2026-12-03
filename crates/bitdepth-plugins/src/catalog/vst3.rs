//! A VST3 bundle as a catalog entry.

use std::path::Path;

use super::{moduleinfo, plist, Format, Kind, PluginId, PluginInfo};

/// The bundle's `moduleinfo.json` where it has one; otherwise its file
/// name, the vendor its identifier names, and an unknown kind.
pub fn info(bundle: &Path) -> PluginInfo {
    let (name, vendor, kind) = match moduleinfo::read(bundle) {
        Some(m) if !m.name.is_empty() => (m.name, m.vendor, m.kind),
        _ => (stem(bundle), plist::vendor(bundle), Kind::Unknown),
    };
    PluginInfo {
        id: PluginId::Bundle(bundle.to_path_buf()),
        name,
        vendor,
        format: Format::Vst3,
        kind,
    }
}

/// The bundle's file name without its extension.
pub fn stem(bundle: &Path) -> String {
    bundle
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}
