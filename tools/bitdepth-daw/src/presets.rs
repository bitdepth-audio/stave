//! Preset folder indexing. A `.vstpreset` needs only its fixed header and
//! Info chunk while browsing; plugin state chunks are read only when loaded.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use stave_preset::{ClassId, MetaInfo};

const HEADER: usize = 48;
const ENTRY: usize = 20;
const MAX_CHUNKS: u32 = 64;
const MAX_INFO: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PresetEntry {
    pub name: String,
    pub plugin: Option<String>,
    pub class_id: Option<String>,
    pub path: PathBuf,
    pub legacy: bool,
    pub loadable: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PluginClass {
    pub name: String,
    pub class_id: String,
}

/// Read a preset's class id and Info metadata without reading Comp or Cont.
fn read_vst3(path: &Path) -> Option<(ClassId, MetaInfo)> {
    let mut f = File::open(path).ok()?;
    let mut header = [0; HEADER];
    f.read_exact(&mut header).ok()?;
    let id = stave_preset::VstPreset::read_class_id(&header).ok()?;
    let list_at = u64::from_le_bytes(header[40..48].try_into().ok()?);
    f.seek(SeekFrom::Start(list_at)).ok()?;
    let mut list_header = [0; 8];
    f.read_exact(&mut list_header).ok()?;
    if &list_header[..4] != b"List" {
        return None;
    }
    let count = u32::from_le_bytes(list_header[4..8].try_into().ok()?);
    if count > MAX_CHUNKS {
        return None;
    }
    let mut entries = vec![0; count as usize * ENTRY];
    f.read_exact(&mut entries).ok()?;
    for e in entries.chunks_exact(ENTRY) {
        if &e[..4] != b"Info" {
            continue;
        }
        let at = u64::from_le_bytes(e[4..12].try_into().ok()?);
        let size = usize::try_from(u64::from_le_bytes(e[12..20].try_into().ok()?)).ok()?;
        if size > MAX_INFO {
            return None;
        }
        f.seek(SeekFrom::Start(at)).ok()?;
        let mut bytes = vec![0; size];
        f.read_exact(&mut bytes).ok()?;
        return Some((id, MetaInfo::parse(&bytes).ok()?));
    }
    Some((id, MetaInfo::default()))
}

fn read_fx_id(path: &Path) -> Option<u32> {
    let mut f = File::open(path).ok()?;
    let mut h = [0; 20];
    f.read_exact(&mut h).ok()?;
    if &h[..4] != b"CcnK" || !matches!(&h[8..12], b"FxCk" | b"FPCh" | b"FxBk" | b"FBCh") {
        return None;
    }
    Some(u32::from_be_bytes(h[16..20].try_into().ok()?))
}

fn scan_dir(dir: &Path, seen: &mut std::collections::HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if !seen.insert(canonical) {
        return;
    }
    let Ok(items) = std::fs::read_dir(dir) else {
        return;
    };
    for item in items.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.starts_with("._") {
            continue;
        }
        if path.is_dir() {
            scan_dir(&path, seen, out);
        } else if path.extension().is_some_and(|e| {
            e.eq_ignore_ascii_case("vstpreset")
                || e.eq_ignore_ascii_case("fxp")
                || e.eq_ignore_ascii_case("fxb")
        }) {
            out.push(path);
        }
    }
}

/// Index the system/user/additional preset folders. Bad files are skipped.
pub fn index(folders: &[PathBuf], plugins: &[PluginClass]) -> Vec<PresetEntry> {
    let mut files = Vec::new();
    let mut seen_dirs = std::collections::HashSet::new();
    for folder in folders {
        scan_dir(folder, &mut seen_dirs, &mut files);
    }
    files.sort();
    files.dedup();
    files
        .into_iter()
        .filter_map(|path| {
            let ext = path.extension()?.to_string_lossy();
            if ext.eq_ignore_ascii_case("vstpreset") {
                let (id, info) = read_vst3(&path)?;
                let plugin = plugins
                    .iter()
                    .find(|p| {
                        <[u8; 32]>::try_from(p.class_id.as_bytes())
                            .ok()
                            .and_then(|bytes| ClassId::from_ascii(bytes).ok())
                            .is_some_and(|known| known.same(&id))
                    })
                    .or_else(|| {
                        info.plugin_name.as_deref().and_then(|name| {
                            plugins.iter().find(|p| p.name.eq_ignore_ascii_case(name))
                        })
                    });
                Some(PresetEntry {
                    name: info.name.unwrap_or_else(|| {
                        path.file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    }),
                    plugin: plugin.map(|p| p.name.clone()).or(info.plugin_name),
                    class_id: Some(id.to_string()),
                    path,
                    legacy: false,
                    loadable: plugin.is_some(),
                    reason: plugin
                        .is_none()
                        .then(|| format!("Preset is for plugin class {id}")),
                })
            } else {
                let fx_id = read_fx_id(&path)?;
                let plugin = plugins.iter().find(|p| {
                    <[u8; 32]>::try_from(p.class_id.as_bytes())
                        .ok()
                        .and_then(|bytes| ClassId::from_ascii(bytes).ok())
                        .and_then(|id| id.vst2_id())
                        == Some(fx_id)
                });
                Some(PresetEntry {
                    name: path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    plugin: plugin.map(|p| p.name.clone()),
                    class_id: plugin.map(|p| p.class_id.clone()),
                    path,
                    legacy: true,
                    loadable: plugin.is_some(),
                    reason: plugin
                        .is_none()
                        .then(|| "for an unmatched VST2 plugin; Bloom does not host VST2".into()),
                })
            }
        })
        .collect()
}

/// Standard VST3 folders for the current platform, in precedence order.
pub fn standard_folders(home: &Path) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    let roots = vec![
        home.join("Library/Audio/Presets"),
        PathBuf::from("/Library/Audio/Presets"),
    ];
    #[cfg(target_os = "windows")]
    let roots = vec![
        home.join("Documents/VST3 Presets"),
        PathBuf::from("C:/ProgramData/VST3 Presets"),
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    let roots = vec![
        home.join(".vst3/presets"),
        PathBuf::from("/usr/share/vst3/presets"),
    ];
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_class_ids_and_only_matches_replacement_fxids() {
        let root = crate::projects::scratch("preset-index");
        let class = ClassId::vst2_replacement(u32::from_be_bytes(*b"Abcd"), "ExamplePlugin");
        let info = MetaInfo {
            name: Some("Bright".into()),
            plugin_name: Some("Example".into()),
            ..Default::default()
        };
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("bright.vstpreset"),
            stave_preset::VstPreset::new(class, vec![1; 4096], None, &info)
                .to_bytes()
                .unwrap(),
        )
        .unwrap();
        let matching = stave_preset::FxPreset::program_bytes(
            u32::from_be_bytes(*b"Abcd"),
            1,
            &stave_preset::FxProgram {
                name: "legacy".into(),
                data: stave_preset::FxData::Params(vec![]),
            },
        );
        let other = stave_preset::FxPreset::program_bytes(
            u32::from_be_bytes(*b"Wxyz"),
            1,
            &stave_preset::FxProgram {
                name: "other".into(),
                data: stave_preset::FxData::Params(vec![]),
            },
        );
        std::fs::write(root.join("match.fxp"), matching).unwrap();
        std::fs::write(root.join("other.fxp"), other).unwrap();
        let plugins = [PluginClass {
            name: "Example".into(),
            class_id: class.to_string(),
        }];
        let found = index(&[root], &plugins);
        assert_eq!(found.len(), 3);
        assert!(found
            .iter()
            .any(|e| e.name == "Bright" && e.plugin.as_deref() == Some("Example")));
        assert!(found.iter().any(|e| e.name == "match" && e.loadable));
        assert!(found
            .iter()
            .any(|e| e.name == "other" && !e.loadable && e.reason.is_some()));
    }
}
