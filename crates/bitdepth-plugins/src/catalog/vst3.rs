//! A VST3 bundle as a catalog entry.

use std::path::Path;

use super::{moduleinfo, plist, Format, Kind, PluginId, PluginInfo};

/// The bundle's `moduleinfo.json` classes where it has one; otherwise its
/// file name, the vendor its identifier names, and an unknown kind.
pub fn infos(bundle: &Path) -> Vec<PluginInfo> {
    let classes: Vec<_> = moduleinfo::read_all(bundle)
        .into_iter()
        .filter(|m| !m.name.is_empty())
        .collect();
    if classes.is_empty() {
        return vec![PluginInfo {
            id: PluginId::Bundle(bundle.to_path_buf()),
            name: stem(bundle),
            vendor: plist::vendor(bundle),
            format: Format::Vst3,
            kind: Kind::Unknown,
        }];
    }
    let multi = classes.len() > 1;
    classes
        .into_iter()
        .enumerate()
        .map(|(idx, m)| {
            let id = match (multi && idx > 0, m.cid) {
                (true, Some(cid)) => PluginId::Vst3Class(bundle.to_path_buf(), cid),
                _ => PluginId::Bundle(bundle.to_path_buf()),
            };
            PluginInfo {
                id,
                name: m.name,
                vendor: m.vendor,
                format: Format::Vst3,
                kind: m.kind,
            }
        })
        .collect()
}

/// The bundle's file name without its extension.
pub fn stem(bundle: &Path) -> String {
    bundle
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}
