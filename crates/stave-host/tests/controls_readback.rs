//! A stave plugin's controller description (pages, macros, roles) read
//! back through the VST3 (`IStaveControls`) and CLAP
//! (`com.bitdepth.stave.controls/1`) hosts, on Tilt linked in-process:
//! both formats hand the host the declaration the plugin made, unchanged.
//! (Pluck's is in realtime_instrument.rs: two stave plugins in one test
//! binary would share their exported entry symbols.)

use std::num::NonZeroUsize;

use stave_core::controls::{ControlMacro, ControlPage, Controls, Role};
use stave_core::params::ParamId;
use stave_host::clap::ClapInstance;
use stave_host::config::HostConfig;
use stave_host::plugin::LoadedPlugin;
use stave_host::realtime::Controller;

fn config() -> HostConfig {
    HostConfig {
        max_block: NonZeroUsize::new(128).unwrap(),
        ..HostConfig::default()
    }
}

fn page(name: &str, ids: &[u32]) -> ControlPage {
    let mut slots = [None; 8];
    for (slot, &id) in slots.iter_mut().zip(ids) {
        *slot = Some(ParamId(id));
    }
    ControlPage {
        name: name.into(),
        slots,
    }
}

fn mac(name: &str, targets: &[(u32, f32, f32)]) -> ControlMacro {
    ControlMacro {
        name: name.into(),
        targets: targets
            .iter()
            .map(|&(id, lo, hi)| (ParamId(id), lo, hi))
            .collect(),
    }
}

/// What examples/tilt declares.
fn tilt_declared() -> Controls {
    Controls {
        pages: vec![page("Tilt", &[1, 2])],
        macros: vec![
            mac("Darker / brighter", &[(1, 0.0, 1.0)]),
            mac("Trim", &[(2, 0.375, 0.625)]),
        ],
        roles: vec![(ParamId(1), Role::Tone), (ParamId(2), Role::Gain)],
    }
}

fn tilt_vst3() -> Controller {
    LoadedPlugin::from_entry_points(stave_host::entry_points!(stave_tilt_vst3), config())
        .expect("tilt loads")
        .split()
        .1
}

fn tilt_clap() -> Controller {
    // SAFETY: tilt's `clap_entry` is a `clap_plugin_entry` (stave-clap
    // asserts its layout against the C header).
    let entry = unsafe {
        &*(std::ptr::addr_of!(stave_tilt_vst3::clap_entry)
            as *const clap_sys::entry::clap_plugin_entry)
    };
    ClapInstance::from_entry(entry, config())
        .expect("tilt opens as CLAP")
        .split()
        .1
}

#[test]
fn vst3_hands_the_host_the_plugins_declaration() {
    assert_eq!(tilt_vst3().controls(), Some(&tilt_declared()));
}

#[test]
fn clap_hands_the_host_the_plugins_declaration() {
    assert_eq!(tilt_clap().controls(), Some(&tilt_declared()));
}

#[test]
fn the_vst3_handle_reads_the_same_declaration_before_split() {
    let plugin =
        LoadedPlugin::from_entry_points(stave_host::entry_points!(stave_tilt_vst3), config())
            .expect("tilt loads");
    let handle = plugin.controller_handle().expect("tilt has a controller");
    assert_eq!(handle.controls(), Ok(Some(&tilt_declared())));
}
