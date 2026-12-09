//! The installed-plugin catalog: every VST3, CLAP and Audio Unit found,
//! read from bundle metadata and the Audio Unit registry, never by
//! instantiating a plugin.
//!
//! ```text
//! info.rs        PluginInfo, Format, Kind
//! id.rs          PluginId: a bundle path, a class in one, or an AU component triple
//! roots.rs       the Plug-Ins folders searched
//! bundles.rs     walking a folder for bundles of one extension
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

/// Every installed plugin: VST3 and CLAP bundles under the user's and
/// the system's `Library/Audio/Plug-Ins`, and every registered effect or
/// instrument Audio Unit. Bitdepth plugins come first, then the rest by
/// name.
#[cfg(not(target_arch = "wasm32"))]
pub fn scan() -> Vec<PluginInfo> {
    let mut all = Vec::new();
    for root in roots::roots() {
        all.extend(
            bundles::find(&root.join("VST3"), "vst3")
                .iter()
                .flat_map(|b| vst3::infos(b)),
        );
        all.extend(
            bundles::find(&root.join("CLAP"), "clap")
                .iter()
                .map(|b| clap::info(b)),
        );
    }
    all.extend(au::infos());
    order::sort(&mut all);
    all
}

#[cfg(target_arch = "wasm32")]
pub fn scan() -> Vec<PluginInfo> {
    crate::web::scan()
}
