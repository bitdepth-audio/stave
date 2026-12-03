//! Installed-plugin checks on the real Cocoa main thread. Run with
//! cargo test -p bitdepth-daw --release --features sd3-native-tests --test sd3_native.
//! BITDEPTH_SD3_STATE is SD3's saved six-output component state. Optionally provide
//! BITDEPTH_SD3_PROJECT to exercise the existing song in a separate scratch project.
#![allow(dead_code, unused_imports)]

mod about;
mod arrange;
mod automation;
mod browser;
mod channel_strip;
mod crash;
mod device;
mod dock;
mod export;
mod graph;
mod keys;
mod media;
mod mixer;
mod plugins;
mod prefs;
mod processors;
mod projects;
mod rig;
mod safe_mode;
mod session;
mod studio;
mod theme;

#[cfg(target_os = "macos")]
fn main() {
    if std::env::var_os("BITDEPTH_SD3_STATE").is_none()
        && std::env::var_os("BITDEPTH_SD3_PROJECT").is_none()
    {
        panic!("Set BITDEPTH_SD3_STATE or BITDEPTH_SD3_PROJECT for the installed-plugin checks.");
    }
    if std::env::var_os("BITDEPTH_SD3_STATE").is_some() {
        studio::sd3_test::sd3_six_stereo_outputs_play_mix_freeze_export_and_reopen();
    }
    if std::env::var_os("BITDEPTH_SD3_PROJECT").is_some() {
        studio::sd3_test::sd3_prepared_project_keeps_midi_and_plays_six_channels();
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    panic!("These installed-plugin checks require macOS.");
}
