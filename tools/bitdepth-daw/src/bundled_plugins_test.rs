use super::*;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn factory_presets_land_in_the_vendor_folders_and_never_replace_one() {
    let dir = std::env::temp_dir().join(format!("bloom-presets-{}", std::process::id()));
    let (src, root) = (dir.join("Presets"), dir.join("user"));
    write(
        &src.join("BitdepthForge/Bitdepth Audio/Forge/Crunch.vstpreset"),
        "factory",
    );
    write(
        &src.join("BitdepthForge/Bitdepth Audio/Forge/Clean.vstpreset"),
        "factory",
    );
    write(
        &src.join("BitdepthChime/Bitdepth Audio/Chime/Bell.vstpreset"),
        "factory",
    );
    write(
        &src.join("BitdepthChime/Bitdepth Audio/Chime/notes.txt"),
        "not a preset",
    );
    write(
        &root.join("Bitdepth Audio/Forge/Crunch.vstpreset"),
        "saved over",
    );

    assert_eq!(copy_presets(&src, &root).unwrap(), 2);
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
    assert_eq!(read("Bitdepth Audio/Forge/Crunch.vstpreset"), "saved over");
    assert_eq!(read("Bitdepth Audio/Forge/Clean.vstpreset"), "factory");
    assert_eq!(read("Bitdepth Audio/Chime/Bell.vstpreset"), "factory");
    assert!(!root.join("Bitdepth Audio/Chime/notes.txt").exists());
    assert_eq!(
        copy_presets(&src, &root).unwrap(),
        0,
        "a second launch copies nothing"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_user_preset_root_is_the_one_vst3_hosts_use() {
    let var = |v: &str| match v {
        "HOME" => Some(OsString::from("/home/a")),
        "USERPROFILE" => Some(OsString::from("C:/Users/a")),
        _ => None,
    };
    let want = if cfg!(target_os = "macos") {
        "/home/a/Library/Audio/Presets"
    } else if cfg!(windows) {
        "C:/Users/a/Documents/VST3 Presets"
    } else {
        "/home/a/.vst3/presets"
    };
    assert_eq!(user_preset_root(var), Some(PathBuf::from(want)));
    assert_eq!(user_preset_root(|_| None), None);
}
