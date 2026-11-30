//! A CLAP bundle as a catalog entry.

use std::path::Path;

use super::vst3::stem;
use super::{plist, Format, Kind, PluginId, PluginInfo};

/// The bundle's file name and the vendor its identifier names. A CLAP's
/// own descriptor (name, vendor, features) is only readable by loading
/// its binary, so the kind is unknown until it is opened.
pub fn info(bundle: &Path) -> PluginInfo {
    PluginInfo {
        id: PluginId::Bundle(bundle.to_path_buf()),
        name: stem(bundle),
        vendor: plist::vendor(bundle),
        format: Format::Clap,
        kind: Kind::Unknown,
    }
}
