//! Preset files from disk (`.vstpreset`, `.fxp`, `.fxb`): any bytes
//! either parse or are refused by name, never panic; a parsed
//! `.vstpreset` writes back to a file that parses to the same preset.
#![no_main]

use libfuzzer_sys::fuzz_target;
use stave_preset::{FxPreset, VstPreset};

fuzz_target!(|bytes: &[u8]| {
    if let Ok(preset) = VstPreset::parse(bytes) {
        let _ = preset.info();
        let again = VstPreset::parse(&preset.to_bytes().expect("a parsed preset writes"))
            .expect("a written preset parses");
        assert_eq!(again, preset, "parse ∘ write is the identity");
    }
    let _ = FxPreset::parse(bytes);
});
