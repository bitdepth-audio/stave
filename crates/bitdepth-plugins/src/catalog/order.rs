//! The catalog's order.

use super::PluginInfo;

/// Bitdepth's plugins first, then everything else; each group by name
/// (case-insensitive), then vendor, then format.
pub fn sort(all: &mut [PluginInfo]) {
    all.sort_by_cached_key(|i| {
        (
            !i.is_bitdepth(),
            i.name.to_lowercase(),
            i.vendor.clone(),
            i.format,
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Format, Kind, PluginId};

    fn info(name: &str, vendor: &str) -> PluginInfo {
        PluginInfo {
            id: PluginId::Bundle(format!("/x/{name}.vst3").into()),
            name: name.into(),
            vendor: vendor.into(),
            format: Format::Vst3,
            kind: Kind::Effect,
        }
    }

    #[test]
    fn bitdepth_first_then_alphabetical() {
        let mut all = vec![
            info("zeta", ""),
            info("Alpha", ""),
            info("Saga", "Bitdepth Audio"),
            info("BitdepthAnvil", ""),
        ];
        sort(&mut all);
        let names: Vec<&str> = all.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["BitdepthAnvil", "Saga", "Alpha", "zeta"]);
    }
}
