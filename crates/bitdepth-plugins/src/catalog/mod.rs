//! The installed-plugin catalog: every VST3, CLAP and Audio Unit found,
//! read from bundle metadata and the Audio Unit registry, never by
//! instantiating a plugin.
//!
//! ```text
//! info.rs        PluginInfo, Format, Kind
//! id.rs          PluginId: a bundle path, a class in one, or an AU component triple
//! roots.rs       each format's folders on this platform
//! bundles.rs     walking a folder for plugins of one extension
//! plist.rs       one string from an XML Info.plist
//! moduleinfo.rs  a VST3 bundle's moduleinfo.json
//! vst3.rs        VST3 bundles → PluginInfo
//! clap.rs        CLAP bundles → PluginInfo
//! au.rs          registered Audio Units → PluginInfo
//! order.rs       Bitdepth first, then alphabetical
//! ```

#[cfg(not(target_arch = "wasm32"))]
mod au;
#[cfg(not(target_arch = "wasm32"))]
mod bundles;
#[cfg(not(target_arch = "wasm32"))]
mod clap;
mod id;
mod info;
#[cfg(not(target_arch = "wasm32"))]
mod moduleinfo;
#[cfg(not(target_arch = "wasm32"))]
mod order;
#[cfg(not(target_arch = "wasm32"))]
mod plist;
#[cfg(not(target_arch = "wasm32"))]
mod roots;
#[cfg(not(target_arch = "wasm32"))]
mod vst3;

pub use id::{ClassId, PluginId};
pub use info::{Format, Kind, PluginInfo};

/// Every installed plugin: VST3 and CLAP plugins in the user's and the
/// system's folders for each format (`roots.rs`), and every registered
/// effect or instrument Audio Unit. Bitdepth plugins come first, then the
/// rest by name.
#[cfg(not(target_arch = "wasm32"))]
pub fn scan() -> Vec<PluginInfo> {
    let env = |v: &str| std::env::var_os(v);
    let mut all = Vec::new();
    for root in roots::roots(Format::Vst3, env) {
        all.extend(
            bundles::find(&root, "vst3")
                .iter()
                .flat_map(|b| vst3::infos(b)),
        );
    }
    for root in roots::roots(Format::Clap, env) {
        all.extend(bundles::find(&root, "clap").iter().map(|b| clap::info(b)));
    }
    all.extend(au::infos());
    order::sort(&mut all);
    all
}

/// The user's own folder for `format`'s plugins (none for Audio Units,
/// or when the environment names no user folder).
#[cfg(not(target_arch = "wasm32"))]
pub fn user_folder(format: Format) -> Option<std::path::PathBuf> {
    roots::user_folder(format, |v| std::env::var_os(v))
}

/// The folder to show a person looking for their plugins.
#[cfg(not(target_arch = "wasm32"))]
pub fn user_plugins() -> Option<std::path::PathBuf> {
    roots::user_plugins(|v| std::env::var_os(v))
}

#[cfg(target_arch = "wasm32")]
pub fn scan() -> Vec<PluginInfo> {
    crate::web::scan()
}
