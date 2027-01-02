//! Preset files through any [`Instance`]: `.vstpreset` (VST3 `Comp` and
//! `Cont` chunks; for CLAP, the CLAP state as `Comp`), and VST2
//! `.fxp`/`.fxb` for a plugin that replaces that VST2 plugin.
//!
//! A file is checked against the instance's class id before any bytes
//! reach the plugin, so a foreign preset changes nothing.

use std::path::Path;

use stave_preset::{vstw_wrap, ClassId, FxPreset, MetaInfo, VstPreset};

use crate::instance::{Instance, StateError};

#[derive(Debug, thiserror::Error)]
pub enum PresetIoError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Format(#[from] stave_preset::Error),
    #[error(transparent)]
    State(#[from] StateError),
    #[error("the instance has no class id to write into or check a preset against")]
    NoClassId,
    #[error("preset class id {found} does not match plugin class id {expected}")]
    WrongClass { expected: ClassId, found: ClassId },
    #[error("a VST2 preset for fxID {fx_id:08X} cannot load into class id {class}: only a plugin replacing that VST2 plugin reads it")]
    WrongVst2 { fx_id: u32, class: ClassId },
    #[error("preset has no Comp component state chunk")]
    MissingComponent,
    #[error("the plugin refused the preset: {reason}")]
    Refused { reason: String },
}

/// Write `inst`'s state to `path` as a `.vstpreset`: the component state
/// as `Comp`, the controller's own state as `Cont` when it has one, and
/// an `Info` chunk named for the file.
pub fn save<I: Instance + ?Sized>(inst: &mut I, path: &Path) -> Result<(), PresetIoError> {
    let class_id = inst.preset_class().ok_or(PresetIoError::NoClassId)?;
    let comp = inst.save_state()?;
    let cont = match inst.save_controller_state() {
        Ok(bytes) => Some(bytes),
        Err(StateError::Unsupported) => None,
        Err(e) => return Err(e.into()),
    };
    let info = MetaInfo {
        name: path.file_stem().map(|s| s.to_string_lossy().into_owned()),
        ..MetaInfo::default()
    };
    let bytes = VstPreset::new(class_id, comp, cont, &info).to_bytes()?;
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Load a `.vstpreset`, `.fxp` or `.fxb` (told apart by their magic)
/// into `inst`. A `.vstpreset` must carry `inst`'s class id; a VST2
/// file loads only into a class whose id follows the VST2-replacement
/// rule for the file's fxID, wrapped as `VstW` the way Steinberg's VST2
/// wrapper and JUCE read it.
pub fn load<I: Instance + ?Sized>(inst: &mut I, path: &Path) -> Result<(), PresetIoError> {
    let bytes = std::fs::read(path)?;
    let expected = inst.preset_class().ok_or(PresetIoError::NoClassId)?;
    if bytes.starts_with(b"CcnK") {
        let fx_id = FxPreset::parse(&bytes)?.fx_id();
        if expected.vst2_id() != Some(fx_id) {
            return Err(PresetIoError::WrongVst2 {
                fx_id,
                class: expected,
            });
        }
        inst.load_state(&vstw_wrap(&bytes))?;
        return Ok(());
    }
    let preset = VstPreset::parse(&bytes)?;
    if !preset.class_id.same(&expected) {
        return Err(PresetIoError::WrongClass {
            expected,
            found: preset.class_id,
        });
    }
    let comp = preset.component().ok_or(PresetIoError::MissingComponent)?;
    // A controller that refuses its chunk must not leave the component
    // holding the preset's half: keep what to put back.
    let before = preset.controller().and_then(|_| inst.save_state().ok());
    inst.load_state(comp)?;
    if let Some(cont) = preset.controller() {
        match inst.load_controller_state(cont) {
            Ok(()) | Err(StateError::Unsupported) => {}
            Err(e) => {
                if let Some(before) = before {
                    inst.load_state(&before)?;
                }
                return Err(e.into());
            }
        }
    }
    Ok(())
}

/// Each factory program of `inst` (the positions of its program param)
/// as `<dir>/<vendor>/<plugin>/<program>.vstpreset`, the folder a VST3
/// host saves the plugin's user presets in and stave-clap's preset
/// discovery lists: the program is selected, and its state is what the
/// plugin's own `getState` returns. Each program starts from the state
/// `inst` came in with, so a program that leaves a param unnamed keeps
/// that param's starting value, not the previous program's. Returns the
/// files written, in program order.
pub fn export_programs<I: Instance + ?Sized>(
    inst: &mut I,
    dir: &Path,
    vendor: &str,
    plugin: &str,
) -> Result<Vec<std::path::PathBuf>, PresetIoError> {
    let Some(program) = inst.params().into_iter().find(|p| p.program) else {
        return Ok(Vec::new());
    };
    let folder = dir.join(file_name(vendor)).join(file_name(plugin));
    std::fs::create_dir_all(&folder)?;
    let start = inst.save_state()?;
    let mut written = Vec::with_capacity(program.step_names.len());
    for (index, name) in program.step_names.iter().enumerate() {
        inst.load_state(&start)?;
        inst.set_param(&program.name, index as f64)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let path = folder.join(format!("{}.vstpreset", file_name(name)));
        save(inst, &path)?;
        written.push(path);
    }
    Ok(written)
}

/// `name` with the characters no file system takes (and path
/// separators) replaced by `_`.
fn file_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::Layout;
    use crate::param::{Param, ParamError, ParamFlags, ParamId};

    /// Two programs; the state is the selected program's name, then
    /// `+warm` while the warm flag is on.
    struct Programs {
        program: usize,
        class: Option<ClassId>,
        /// Set by "Warm / Dark" and left alone by "Bright", which names
        /// no value for it: a partial program, as factory presets are.
        warm: bool,
    }

    const NAMES: [&str; 2] = ["Warm / Dark", "Bright"];

    impl Instance for Programs {
        fn layout(&self) -> Layout {
            Layout {
                inputs: 0,
                outputs: 1,
                sample_rate: 48_000.0,
                max_block: 64,
            }
        }
        fn process(&mut self, _: &[&[f32]], _: &mut [&mut [f32]], _: &[stave_core::Event]) {}
        fn params(&self) -> Vec<Param> {
            vec![Param {
                id: ParamId(1),
                name: "Program".into(),
                group: String::new(),
                unit: String::new(),
                min: 0.0,
                max: 1.0,
                default: 0.0,
                value: self.program as f64,
                normalized: self.program as f64,
                step_count: 1,
                step_names: NAMES.map(String::from).to_vec(),
                flags: ParamFlags::default(),
                read_only: false,
                program: true,
            }]
        }
        fn set_param(&mut self, _: &str, value: f64) -> Result<(), ParamError> {
            self.program = value as usize;
            self.warm |= self.program == 0;
            Ok(())
        }
        fn save_state(&mut self) -> Result<Vec<u8>, StateError> {
            let warm = if self.warm { "+warm" } else { "" };
            Ok(format!("{}{warm}", NAMES[self.program]).into_bytes())
        }
        fn load_state(&mut self, bytes: &[u8]) -> Result<(), StateError> {
            let (name, warm) = match bytes.strip_suffix(b"+warm") {
                Some(name) => (name, true),
                None => (bytes, false),
            };
            self.program = NAMES
                .iter()
                .position(|n| n.as_bytes() == name)
                .ok_or(StateError::Unreadable { bytes: bytes.len() })?;
            self.warm = warm;
            Ok(())
        }
        fn preset_class(&self) -> Option<ClassId> {
            self.class
        }
    }

    fn class() -> ClassId {
        ClassId::derived("com.example.programs", "component")
    }

    #[test]
    fn each_program_is_exported_with_its_own_state() {
        let dir = std::env::temp_dir().join(format!("stave-export-{}", std::process::id()));
        let mut inst = Programs {
            program: 0,
            class: Some(class()),
            warm: false,
        };
        let files = export_programs(&mut inst, &dir, "Bitdepth Audio", "Demo: Synth").unwrap();
        let folder = dir.join("Bitdepth Audio").join("Demo_ Synth");
        assert_eq!(
            files,
            [
                folder.join("Warm _ Dark.vstpreset"),
                folder.join("Bright.vstpreset")
            ]
        );
        // Each program as a fresh instance selects it: "Bright" names
        // no warmth, so it must not carry the warmth "Warm / Dark" left.
        for (file, state) in files.iter().zip(["Warm / Dark+warm", "Bright"]) {
            let preset = VstPreset::parse(&std::fs::read(file).unwrap()).unwrap();
            assert!(preset.class_id.same(&class()));
            assert_eq!(preset.component(), Some(state.as_bytes()));
            assert_eq!(preset.controller(), None);
        }
        load(&mut inst, &files[0]).unwrap();
        assert_eq!((inst.program, inst.warm), (0, true));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_vst2_preset_loads_only_into_its_replacement_wrapped_as_vstw() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("stave-vst2-{}.fxp", std::process::id()));
        let fx_id = u32::from_be_bytes(*b"Prog");
        let program = stave_preset::FxProgram {
            name: "Bright".into(),
            data: stave_preset::FxData::Chunk(b"Bright".to_vec()),
        };
        let fxp = FxPreset::program_bytes(fx_id, 1, &program);
        std::fs::write(&path, &fxp).unwrap();

        let mut other = Programs {
            program: 0,
            class: Some(class()),
            warm: false,
        };
        assert!(matches!(
            load(&mut other, &path),
            Err(PresetIoError::WrongVst2 { fx_id: id, .. }) if id == fx_id
        ));
        assert_eq!(other.program, 0);

        // The replacement gets the VstW block: this double can't read it,
        // so the refusal names the wrapped length.
        let mut replacement = Programs {
            program: 0,
            class: Some(ClassId::vst2_replacement(fx_id, "Programs")),
            warm: false,
        };
        assert!(matches!(
            load(&mut replacement, &path),
            Err(PresetIoError::State(StateError::Unreadable { bytes })) if bytes == fxp.len() + 16
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn no_class_id_no_preset() {
        let mut inst = Programs {
            program: 1,
            class: None,
            warm: false,
        };
        let path = std::env::temp_dir().join("stave-never-written.vstpreset");
        assert!(matches!(
            save(&mut inst, &path),
            Err(PresetIoError::NoClassId)
        ));
        assert!(!path.exists());
    }
}
