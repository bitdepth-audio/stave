//! A VST3 bundle as a catalog entry.

use std::path::Path;

use super::moduleinfo::{self, ModuleInfo};
use super::{plist, Format, Kind, PluginId, PluginInfo};

/// The bundle's `moduleinfo.json` classes where it has one; otherwise its
/// file name, the vendor its identifier names, and an unknown kind.
pub fn infos(bundle: &Path) -> Vec<PluginInfo> {
    let listed = of_classes(bundle, moduleinfo::read_all(bundle));
    if !listed.is_empty() {
        return listed;
    }
    vec![PluginInfo {
        id: PluginId::Bundle(bundle.to_path_buf()),
        name: stem(bundle),
        vendor: plist::vendor(bundle),
        format: Format::Vst3,
        kind: Kind::Unknown,
    }]
}

/// An entry per named audio module class, `classes` in the file's order.
/// The first class is the one opening the bundle by its path gives, so it
/// is the bundle's own id; a later class is named by its class id, and is
/// left out without one (it could only be opened as the first).
fn of_classes(bundle: &Path, classes: Vec<ModuleInfo>) -> Vec<PluginInfo> {
    classes
        .into_iter()
        .enumerate()
        .filter_map(|(position, m)| {
            let id = match (position, m.class) {
                (0, _) => PluginId::Bundle(bundle.to_path_buf()),
                (_, Some(class)) => PluginId::Vst3Class(bundle.to_path_buf(), class),
                (_, None) => return None,
            };
            (!m.name.is_empty()).then_some(PluginInfo {
                id,
                name: m.name,
                vendor: m.vendor,
                format: Format::Vst3,
                kind: m.kind,
            })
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

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "000102030405060708090A0B0C0D0E0F";
    const B: &str = "F0E0D0C0B0A090807060504030201000";

    /// The (name, id text) of each entry for a bundle whose
    /// `moduleinfo.json` lists `classes`, after a controller class.
    fn listed(classes: &[&str]) -> Vec<(String, String)> {
        let json = format!(
            r#"{{ "Classes": [ {{ "Category": "Component Controller Class", "Name": "Ctl", "CID": "{B}" }}, {} ] }}"#,
            classes.join(", ")
        );
        of_classes(Path::new("/P/Two.vst3"), moduleinfo::parse_all(&json))
            .into_iter()
            .map(|i| (i.name, i.id.to_string()))
            .collect()
    }

    fn class(name: &str, cid: &str) -> String {
        format!(r#"{{ "Category": "Audio Module Class", "Name": "{name}", "CID": "{cid}" }}"#)
    }

    fn entry(name: &str, id: &str) -> (String, String) {
        (name.to_string(), id.to_string())
    }

    #[test]
    fn the_first_class_is_the_bundle_and_a_later_one_its_class_id() {
        assert_eq!(
            listed(&[&class("A", A), &class("B", B)]),
            [
                entry("A", "/P/Two.vst3"),
                entry("B", &format!("/P/Two.vst3#{B}"))
            ]
        );
        assert_eq!(listed(&[&class("A", "")]), [entry("A", "/P/Two.vst3")]);
    }

    /// Listed as the bundle, it would open as "A".
    #[test]
    fn a_later_class_without_a_class_id_is_not_listed() {
        for cid in ["", "0001", &A.replace('0', "x")] {
            assert_eq!(
                listed(&[&class("A", A), &class("B", cid), &class("C", B)]),
                [
                    entry("A", "/P/Two.vst3"),
                    entry("C", &format!("/P/Two.vst3#{B}"))
                ],
                "{cid}"
            );
        }
    }

    /// The first class is first in the file, named or not: the next one
    /// does not take the bundle's id (and open as the unnamed one).
    #[test]
    fn an_unnamed_first_class_leaves_the_others_their_class_ids() {
        assert_eq!(
            listed(&[&class("", A), &class("B", B)]),
            [entry("B", &format!("/P/Two.vst3#{B}"))]
        );
        assert!(listed(&[&class("", A)]).is_empty());
    }

    /// A bundle's own class id is its first audio module class's, read
    /// from `moduleinfo.json` without loading it; a later class names its own.
    #[test]
    fn the_class_id_of_a_plugin_id_is_known_without_loading_it() {
        let bundle = std::env::temp_dir()
            .join(format!("vst3-class-{}", std::process::id()))
            .join("Two.vst3");
        let resources = bundle.join("Contents/Resources");
        std::fs::create_dir_all(&resources).unwrap();
        let json = format!(
            r#"{{ "Classes": [ {{ "Category": "Component Controller Class", "Name": "Ctl", "CID": "{B}" }}, {} ] }}"#,
            class("A", A)
        );
        std::fs::write(resources.join("moduleinfo.json"), json).unwrap();
        let class_of = |id: PluginId| super::super::vst3_class(&id).map(|c| c.to_string());
        assert_eq!(class_of(PluginId::Bundle(bundle.clone())), Some(A.into()));
        assert_eq!(
            class_of(PluginId::Vst3Class(bundle.clone(), B.parse().unwrap())),
            Some(B.into())
        );
        assert_eq!(class_of(PluginId::Bundle("/nowhere/X.vst3".into())), None);
        std::fs::remove_dir_all(bundle.parent().unwrap()).unwrap();
    }
}
