//! ABI-level soundness tests for the CLAP wrapper, mirroring
//! `stave-vst3/tests/wrapper_abi.rs`: drive the plugin through the real
//! `clap_entry` → factory → create → activate → process path.
//!
//! In-place processing bit-exact vs split buffers; two simultaneously-live
//! instances keep independent DSP state (proven through delay-line state).

// Every `unsafe` block here plays the host: it calls the plugin's C ABI
// with pointers this file owns, under clap.h's contract. Miri runs it.
#![allow(clippy::undocumented_unsafe_blocks)]

use std::ffi::{c_char, c_void};
use std::ptr;

use stave_clap::sys::*;
use stave_core::runtime::Erased;
use stave_core::Preset;
use stave_core::{Block, Info, Tail, Telemetry};
use std::sync::Arc;

// Same shape as the VST3 fixture: linear (gain) + stateful (delay).
const TAPS: usize = 16;

struct TestEcho {
    dly: [[f32; TAPS]; 2],
    pos: usize,
}

impl Erased for TestEcho {
    const INFO: Info = Info {
        id: "com.stave.test.echo-clap",
        name: "Test Echo (CLAP)",
        vendor: "stave tests",
        version: "0.0.0",
        url: "",
        description: "ABI soundness fixture",
        features: &[],
        au: None,
    };

    fn new(_telemetry: &Telemetry) -> Self {
        Self {
            dly: [[0.0; TAPS]; 2],
            pos: 0,
        }
    }

    fn reset(&mut self) {
        self.dly = [[0.0; TAPS]; 2];
        self.pos = 0;
    }

    fn tail(&self) -> Tail {
        Tail::Samples(TAPS as u32)
    }

    fn presets(&self) -> Arc<[Preset]> {
        vec![
            Preset::from_pairs("Factory", &[]),
            Preset::from_pairs("Bright", &[]),
        ]
        .into()
    }

    fn process(&mut self, block: &mut Block<'_>) {
        let chans = block
            .output()
            .channel_count()
            .min(2)
            .min(block.input().channel_count());
        for f in 0..block.frames() {
            for c in 0..chans {
                let x = block.input().channel(c)[f];
                let d = self.dly[c][self.pos];
                self.dly[c][self.pos] = x;
                block.output().channel_mut(c)[f] = 0.5 * x + 0.25 * d;
            }
            self.pos = (self.pos + 1) % TAPS;
        }
    }
}

impl stave_clap::wrapper::ClapExport for TestEcho {
    const VST3_CLASS_ID: Option<[u8; 16]> = Some(*b"0123456789ABCDEF");
}

stave_clap::export_clap!(TestEcho);

// ===========================================================================
// Minimal host plumbing
// ===========================================================================

struct HostInstance {
    plugin: *const ClapPlugin,
}

unsafe fn create_instance() -> HostInstance {
    let get_factory = clap_entry.get_factory.expect("entry has get_factory");
    let factory =
        unsafe { get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr()) } as *const ClapPluginFactory;
    assert!(!factory.is_null(), "factory lookup failed");
    let create = unsafe { (*factory).create_plugin.expect("factory has create_plugin") };
    let plugin = unsafe { create(factory, ptr::null(), c"com.stave.test.echo-clap".as_ptr()) };
    assert!(!plugin.is_null(), "create_plugin failed");
    let init = unsafe { (*plugin).init.expect("plugin has init") };
    assert!(unsafe { init(plugin) });
    HostInstance { plugin }
}

impl HostInstance {
    unsafe fn activate(&self, sample_rate: f64, max_frames: u32) {
        let f = unsafe { (*self.plugin).activate.expect("activate") };
        assert!(unsafe { f(self.plugin, sample_rate, 1, max_frames) });
    }

    unsafe fn process(&self, in_ptrs: &mut [*mut f32], out_ptrs: &mut [*mut f32], frames: usize) {
        let in_buf = ClapAudioBuffer {
            data32: in_ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: in_ptrs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };
        let mut out_buf = ClapAudioBuffer {
            data32: out_ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: out_ptrs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };
        let process = ClapProcess {
            steady_time: -1,
            frames_count: frames as u32,
            transport: ptr::null(),
            audio_inputs: &in_buf,
            audio_outputs: &mut out_buf,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        let f = unsafe { (*self.plugin).process.expect("process") };
        assert_eq!(unsafe { f(self.plugin, &process) }, CLAP_PROCESS_CONTINUE);
    }

    unsafe fn destroy(self) {
        let f = unsafe { (*self.plugin).destroy.expect("destroy") };
        unsafe { f(self.plugin) };
    }
}

fn test_signal(len: usize, seed: u32) -> Vec<f32> {
    let mut state = seed.wrapping_mul(2654435761).max(1);
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        })
        .collect()
}

// Under Miri every frame is interpreted: three short blocks still
// cross every block boundary and every unsafe path.
const FRAMES: usize = if cfg!(miri) { 24 } else { 64 };
const BLOCKS: usize = if cfg!(miri) { 3 } else { 8 };

// ===========================================================================
// Checks
// ===========================================================================

#[test]
fn in_place_processing_matches_split_buffers() {
    let signal_l = test_signal(FRAMES * BLOCKS, 1);
    let signal_r = test_signal(FRAMES * BLOCKS, 2);

    let reference = unsafe {
        let inst = create_instance();
        inst.activate(48_000.0, FRAMES as u32);
        let mut out_all = vec![vec![0.0f32; FRAMES * BLOCKS]; 2];
        let mut in_l = vec![0.0f32; FRAMES];
        let mut in_r = vec![0.0f32; FRAMES];
        let mut out_l = vec![0.0f32; FRAMES];
        let mut out_r = vec![0.0f32; FRAMES];
        for b in 0..BLOCKS {
            let base = b * FRAMES;
            in_l.copy_from_slice(&signal_l[base..base + FRAMES]);
            in_r.copy_from_slice(&signal_r[base..base + FRAMES]);
            let mut ins = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
            let mut outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
            inst.process(&mut ins, &mut outs, FRAMES);
            out_all[0][base..base + FRAMES].copy_from_slice(&out_l);
            out_all[1][base..base + FRAMES].copy_from_slice(&out_r);
        }
        inst.destroy();
        out_all
    };

    let in_place = unsafe {
        let inst = create_instance();
        inst.activate(48_000.0, FRAMES as u32);
        let mut out_all = vec![vec![0.0f32; FRAMES * BLOCKS]; 2];
        let mut buf_l = vec![0.0f32; FRAMES];
        let mut buf_r = vec![0.0f32; FRAMES];
        for b in 0..BLOCKS {
            let base = b * FRAMES;
            buf_l.copy_from_slice(&signal_l[base..base + FRAMES]);
            buf_r.copy_from_slice(&signal_r[base..base + FRAMES]);
            let mut ins = [buf_l.as_mut_ptr(), buf_r.as_mut_ptr()];
            let mut outs = [buf_l.as_mut_ptr(), buf_r.as_mut_ptr()];
            inst.process(&mut ins, &mut outs, FRAMES);
            out_all[0][base..base + FRAMES].copy_from_slice(&buf_l);
            out_all[1][base..base + FRAMES].copy_from_slice(&buf_r);
        }
        inst.destroy();
        out_all
    };

    for c in 0..2 {
        for (i, (a, b)) in reference[c].iter().zip(&in_place[c]).enumerate() {
            assert!(
                a.to_bits() == b.to_bits(),
                "channel {c} sample {i}: split={a} in-place={b} (bit mismatch)"
            );
        }
    }
}

/// Host reset clears DSP state (no stale ring-in), and
/// the tail extension reports the trait's value.
#[test]
fn reset_clears_state_and_tail_is_reported() {
    unsafe {
        let inst = create_instance();
        inst.activate(48_000.0, FRAMES as u32);

        // clap.tail reflects Tail::Samples(16).
        let get_ext = (*inst.plugin).get_extension.expect("get_extension");
        let tail_ext = get_ext(inst.plugin, CLAP_EXT_TAIL.as_ptr());
        assert!(!tail_ext.is_null(), "clap.tail must be served");
        let tail_ext = &*(tail_ext as *const ClapPluginTail);
        assert_eq!((tail_ext.get.unwrap())(inst.plugin), TAPS as u32);

        // Prime the delay line with signal…
        let sig = test_signal(FRAMES, 5);
        let mut in_l = sig.clone();
        let mut in_r = sig.clone();
        let mut out_l = vec![0.0f32; FRAMES];
        let mut out_r = vec![0.0f32; FRAMES];
        let mut ins = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
        let mut outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        inst.process(&mut ins, &mut outs, FRAMES);

        // …host resets…
        ((*inst.plugin).reset.expect("reset"))(inst.plugin);

        // …then silence in must be silence out: no tap residue.
        let mut zin_l = vec![0.0f32; FRAMES];
        let mut zin_r = vec![0.0f32; FRAMES];
        let mut zins = [zin_l.as_mut_ptr(), zin_r.as_mut_ptr()];
        inst.process(&mut zins, &mut outs, FRAMES);
        assert!(
            out_l.iter().all(|&v| v == 0.0),
            "stale delay state rang past reset"
        );
        inst.destroy();
    }
}

#[test]
fn two_instances_keep_independent_state() {
    unsafe {
        let a = create_instance();
        let b = create_instance();
        a.activate(48_000.0, FRAMES as u32);
        b.activate(48_000.0, FRAMES as u32);

        let sig = test_signal(FRAMES, 7);
        let silence = vec![0.0f32; FRAMES];

        let run = |inst: &HostInstance, input: &[f32]| -> Vec<f32> {
            let mut in_l = input.to_vec();
            let mut in_r = input.to_vec();
            let mut out_l = vec![0.0f32; FRAMES];
            let mut out_r = vec![0.0f32; FRAMES];
            let mut ins = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
            let mut outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
            inst.process(&mut ins, &mut outs, FRAMES);
            out_l
        };

        // Prime A's delay line with signal; B's with silence.
        run(&a, &sig);
        run(&b, &silence);

        // Same input now — outputs must differ exactly by A's primed
        // delay state: y = 0.5·x + 0.25·x[n−16], where the first TAPS
        // frames pull from the PREVIOUS block's tail.
        let out_a = run(&a, &sig);
        let out_b = run(&b, &sig);

        let tail = &sig[FRAMES - TAPS..]; // what block 1 left in the line
        for f in 0..TAPS {
            let expect_a = 0.5 * sig[f] + 0.25 * tail[f];
            let expect_b = 0.5 * sig[f]; // B's line held silence
            assert_eq!(out_a[f].to_bits(), expect_a.to_bits(), "A frame {f}");
            assert_eq!(out_b[f].to_bits(), expect_b.to_bits(), "B frame {f}");
        }

        a.destroy();
        b.destroy();
    }
}

/// A host's null channel pointer never reaches the plugin as a slice
/// (Miri checks no slice is built from null): a null input reads as
/// silence, a null output is written to scratch, and the real channels
/// run exactly as with real buffers.
#[test]
fn null_channel_pointers_read_silence_and_write_scratch() {
    let signal = test_signal(FRAMES * BLOCKS, 3);
    let run = |null_in_l: bool, null_out_l: bool| -> (Vec<f32>, Vec<f32>) {
        unsafe {
            let inst = create_instance();
            inst.activate(48_000.0, FRAMES as u32);
            let (mut all_l, mut all_r) = (Vec::new(), Vec::new());
            for b in 0..BLOCKS {
                let block = &signal[b * FRAMES..(b + 1) * FRAMES];
                let mut in_l = if null_in_l {
                    vec![0.0; FRAMES]
                } else {
                    block.to_vec()
                };
                let mut in_r = block.to_vec();
                let mut out_l = vec![0.0f32; FRAMES];
                let mut out_r = vec![0.0f32; FRAMES];
                let mut ins = [in_l.as_mut_ptr(), in_r.as_mut_ptr()];
                if null_in_l {
                    ins[0] = ptr::null_mut();
                }
                let mut outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
                if null_out_l {
                    outs[0] = ptr::null_mut();
                }
                inst.process(&mut ins, &mut outs, FRAMES);
                all_l.extend_from_slice(&out_l);
                all_r.extend_from_slice(&out_r);
            }
            inst.destroy();
            (all_l, all_r)
        }
    };
    let (ref_l, ref_r) = run(false, false);
    let (null_in_l, null_in_r) = run(true, false);
    assert!(
        null_in_l.iter().all(|&v| v == 0.0),
        "a null input is silence"
    );
    assert_eq!(null_in_r, ref_r, "the real channel is untouched");
    let (null_out_l, null_out_r) = run(false, true);
    assert!(
        null_out_l.iter().all(|&v| v == 0.0),
        "the host buffer was never written"
    );
    assert_eq!(null_out_r, ref_r);
    assert!(
        ref_l.iter().any(|&v| v != 0.0),
        "precondition: the fixture runs"
    );
}

// ===========================================================================
// Preset discovery and preset-load, as a CLAP host's indexer and browser
// ===========================================================================

/// What the indexer and receiver were told, one line each.
static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// Serializes the tests that share `SEEN`.
static PRESET_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn seen(line: String) {
    SEEN.lock().unwrap().push(line);
}

fn take_seen() -> Vec<String> {
    std::mem::take(&mut *SEEN.lock().unwrap())
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        "<null>".into()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }
            .to_string_lossy()
            .into_owned()
    }
}

unsafe extern "C" fn declare_location(
    _: *const ClapPresetDiscoveryIndexer,
    location: *const ClapPresetDiscoveryLocation,
) -> bool {
    let l = unsafe { &*location };
    let (name, path) = unsafe { (text(l.name), text(l.location)) };
    seen(format!("location {} {} {name} {path}", l.kind, l.flags));
    true
}

unsafe extern "C" fn declare_filetype(
    _: *const ClapPresetDiscoveryIndexer,
    filetype: *const ClapPresetDiscoveryFiletype,
) -> bool {
    seen(format!("filetype {}", unsafe {
        text((*filetype).file_extension)
    }));
    true
}

unsafe extern "C" fn begin_preset(
    _: *const ClapPresetDiscoveryMetadataReceiver,
    name: *const c_char,
    key: *const c_char,
) -> bool {
    seen(format!("preset {} {}", unsafe { text(name) }, unsafe {
        text(key)
    }));
    true
}

unsafe extern "C" fn add_plugin_id(
    _: *const ClapPresetDiscoveryMetadataReceiver,
    id: *const ClapUniversalPluginId,
) {
    seen(format!("for {} {}", unsafe { text((*id).abi) }, unsafe {
        text((*id).id)
    }));
}

unsafe extern "C" fn set_flags(_: *const ClapPresetDiscoveryMetadataReceiver, flags: u32) {
    seen(format!("flags {flags}"));
}

unsafe extern "C" fn receiver_error(
    _: *const ClapPresetDiscoveryMetadataReceiver,
    _: i32,
    message: *const c_char,
) {
    seen(format!("error {}", unsafe { text(message) }));
}

const RECEIVER: ClapPresetDiscoveryMetadataReceiver = ClapPresetDiscoveryMetadataReceiver {
    receiver_data: ptr::null_mut(),
    on_error: Some(receiver_error),
    begin_preset: Some(begin_preset),
    add_plugin_id: Some(add_plugin_id),
    set_soundpack_id: None,
    set_flags: Some(set_flags),
    add_creator: None,
    set_description: None,
    set_timestamps: None,
    add_feature: None,
    add_extra_info: None,
};

unsafe extern "C" fn preset_loaded(
    _: *const ClapHost,
    kind: u32,
    location: *const c_char,
    key: *const c_char,
) {
    seen(format!(
        "loaded {kind} {} {}",
        unsafe { text(location) },
        unsafe { text(key) }
    ));
}

unsafe extern "C" fn preset_failed(
    _: *const ClapHost,
    kind: u32,
    _: *const c_char,
    _: *const c_char,
    _: i32,
    message: *const c_char,
) {
    seen(format!("failed {kind} {}", unsafe { text(message) }));
}

static HOST_PRESET_LOAD: ClapHostPresetLoad = ClapHostPresetLoad {
    on_error: Some(preset_failed),
    loaded: Some(preset_loaded),
};

unsafe extern "C" fn host_extension(_: *const ClapHost, id: *const c_char) -> *const c_void {
    if unsafe { std::ffi::CStr::from_ptr(id) } == CLAP_EXT_PRESET_LOAD {
        ptr::from_ref(&HOST_PRESET_LOAD).cast()
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn host_nothing(_: *const ClapHost) {}

struct Host(ClapHost);
// SAFETY: every pointer in the host is to 'static data.
unsafe impl Sync for Host {}

static PRESET_HOST: Host = Host(ClapHost {
    clap_version: CLAP_VERSION,
    host_data: ptr::null_mut(),
    name: c"preset test host".as_ptr(),
    vendor: c"".as_ptr(),
    url: c"".as_ptr(),
    version: c"".as_ptr(),
    get_extension: Some(host_extension),
    request_restart: Some(host_nothing),
    request_process: Some(host_nothing),
    request_callback: Some(host_nothing),
});

/// A provider for the fixture, initialized as a host's indexer does.
unsafe fn provider() -> (
    *const ClapPresetDiscoveryProvider,
    Box<ClapPresetDiscoveryIndexer>,
) {
    let get_factory = clap_entry.get_factory.unwrap();
    let factory = unsafe { get_factory(CLAP_PRESET_DISCOVERY_FACTORY_ID.as_ptr()) }
        .cast::<ClapPresetDiscoveryFactory>();
    assert!(!factory.is_null());
    let compat = unsafe { get_factory(CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT.as_ptr()) };
    assert_eq!(
        compat,
        factory.cast(),
        "the draft id names the same factory"
    );
    assert_eq!(unsafe { (*factory).count.unwrap()(factory) }, 1);
    let desc = unsafe { &*(*factory).get_descriptor.unwrap()(factory, 0) };
    assert_eq!(unsafe { text(desc.id) }, "com.stave.test.echo-clap");
    let indexer = Box::new(ClapPresetDiscoveryIndexer {
        clap_version: CLAP_VERSION,
        name: c"test".as_ptr(),
        vendor: c"stave".as_ptr(),
        url: c"".as_ptr(),
        version: c"0".as_ptr(),
        indexer_data: ptr::null_mut(),
        declare_filetype: Some(declare_filetype),
        declare_location: Some(declare_location),
        declare_soundpack: None,
        get_extension: None,
    });
    let provider = unsafe { (*factory).create.unwrap()(factory, &*indexer, desc.id) };
    assert!(!provider.is_null());
    assert!(
        take_seen().is_empty(),
        "locations are declared in init, not create"
    );
    assert!(unsafe { (*provider).init.unwrap()(provider) });
    (provider, indexer)
}

unsafe fn preset_load(plugin: *const ClapPlugin) -> &'static ClapPluginPresetLoad {
    let ext = unsafe { (*plugin).get_extension.unwrap()(plugin, CLAP_EXT_PRESET_LOAD.as_ptr()) };
    assert!(!ext.is_null());
    unsafe { &*ext.cast::<ClapPluginPresetLoad>() }
}

unsafe fn plugin_with_host() -> *const ClapPlugin {
    let get_factory = clap_entry.get_factory.unwrap();
    let factory =
        unsafe { get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr()) }.cast::<ClapPluginFactory>();
    let plugin = unsafe {
        (*factory).create_plugin.unwrap()(
            factory,
            &PRESET_HOST.0,
            c"com.stave.test.echo-clap".as_ptr(),
        )
    };
    assert!(unsafe { (*plugin).init.unwrap()(plugin) });
    plugin
}

#[test]
fn factory_presets_are_listed_through_discovery_and_load_by_their_key() {
    let _one = PRESET_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        take_seen();
        let (provider, _indexer) = provider();
        let declared = take_seen();
        assert_eq!(declared[0], "location 1 1 Test Echo (CLAP) <null>");
        assert_eq!(declared[1], "filetype vstpreset");
        // The user folder is declared only when it exists (and under
        // Miri there is no HOME at all).
        if let Some(user) = declared.get(2) {
            assert!(
                user.starts_with("location 0 2 VST3 user presets "),
                "{user}"
            );
            assert!(user.ends_with("stave tests/Test Echo (CLAP)"), "{user}");
        }

        let get_metadata = (*provider).get_metadata.unwrap();
        assert!(get_metadata(
            provider,
            CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
            ptr::null(),
            &RECEIVER
        ));
        assert_eq!(
            take_seen(),
            [
                "preset Factory 0",
                "for clap com.stave.test.echo-clap",
                "flags 1",
                "preset Bright 1",
                "for clap com.stave.test.echo-clap",
                "flags 1",
            ]
        );

        let plugin = plugin_with_host();
        let load = preset_load(plugin).from_location.unwrap();
        assert!(load(
            plugin,
            CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
            ptr::null(),
            c"1".as_ptr()
        ));
        assert_eq!(take_seen(), ["loaded 1 <null> 1"]);
        assert!(!load(
            plugin,
            CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
            ptr::null(),
            c"2".as_ptr()
        ));
        assert_eq!(take_seen(), ["failed 1 no factory preset 2: there are 2"]);

        (*plugin).destroy.unwrap()(plugin);
        (*provider).destroy.unwrap()(provider);
    }
}

#[test]
#[cfg_attr(miri, ignore = "sets HOME and makes folders")]
fn the_user_folder_is_declared_only_once_it_exists() {
    // A host crawls every FILE location it is given, and a missing one
    // is an error there (clap-validator's preset-discovery-crawl).
    let _one = PRESET_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("stave-clap-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let before = std::env::var_os(var);
    std::env::set_var(var, &home);
    let root = if cfg!(target_os = "macos") {
        "Library/Audio/Presets"
    } else if cfg!(windows) {
        "Documents/VST3 Presets"
    } else {
        ".vst3/presets"
    };
    let folder = home.join(root).join("stave tests").join("Test Echo (CLAP)");
    let declared = || unsafe {
        take_seen();
        let (provider, _indexer) = provider();
        (*provider).destroy.unwrap()(provider);
        take_seen()
    };

    let missing = declared();
    std::fs::create_dir_all(&folder).unwrap();
    let present = declared();
    match before {
        Some(v) => std::env::set_var(var, v),
        None => std::env::remove_var(var),
    }
    std::fs::remove_dir_all(&home).unwrap();

    assert_eq!(
        missing,
        ["location 1 1 Test Echo (CLAP) <null>", "filetype vstpreset"]
    );
    assert_eq!(present.len(), 3, "{present:?}");
    assert_eq!(
        present[2],
        format!("location 0 2 VST3 user presets {}", folder.display())
    );
}

#[test]
#[cfg_attr(miri, ignore = "reads and writes preset files")]
fn user_vstpresets_are_listed_by_class_id_and_load_their_comp_chunk() {
    let _one = PRESET_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        take_seen();
        let (provider, _indexer) = provider();
        take_seen();
        let plugin = plugin_with_host();

        let mut state = Vec::new();
        let stream = ClapOstream {
            ctx: (&mut state as *mut Vec<u8>).cast(),
            write: Some(append_state),
        };
        let state_ext = (*plugin).get_extension.unwrap()(plugin, CLAP_EXT_STATE.as_ptr())
            .cast::<ClapPluginState>();
        assert!((*state_ext).save.unwrap()(plugin, &stream));

        let file = |name: &str, class: [u8; 16]| {
            let path = std::env::temp_dir().join(format!(
                "stave-clap-{name}-{}.vstpreset",
                std::process::id()
            ));
            let preset = stave_preset::VstPreset::new(
                stave_preset::ClassId::from_tuid(class),
                state.clone(),
                None,
                &stave_preset::MetaInfo {
                    name: Some(format!("User {name}")),
                    ..Default::default()
                },
            );
            std::fs::write(&path, preset.to_bytes().unwrap()).unwrap();
            let c = std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap();
            (path, c)
        };
        let (ours, ours_c) = file("ours", *b"0123456789ABCDEF");
        let (theirs, theirs_c) = file("theirs", *b"FEDCBA9876543210");

        let get_metadata = (*provider).get_metadata.unwrap();
        assert!(get_metadata(
            provider,
            CLAP_PRESET_DISCOVERY_LOCATION_FILE,
            ours_c.as_ptr(),
            &RECEIVER
        ));
        assert_eq!(
            take_seen(),
            [
                "preset User ours <null>".to_string(),
                "for clap com.stave.test.echo-clap".into(),
                "for vst3 30313233343536373839414243444546".into(),
                "flags 2".into(),
            ]
        );
        assert!(get_metadata(
            provider,
            CLAP_PRESET_DISCOVERY_LOCATION_FILE,
            theirs_c.as_ptr(),
            &RECEIVER
        ));
        assert!(
            take_seen().is_empty(),
            "another plugin's preset is not listed"
        );

        let load = preset_load(plugin).from_location.unwrap();
        assert!(load(
            plugin,
            CLAP_PRESET_DISCOVERY_LOCATION_FILE,
            ours_c.as_ptr(),
            ptr::null()
        ));
        assert_eq!(take_seen(), [format!("loaded 0 {} <null>", ours.display())]);
        assert!(!load(
            plugin,
            CLAP_PRESET_DISCOVERY_LOCATION_FILE,
            theirs_c.as_ptr(),
            ptr::null()
        ));
        let failed = take_seen();
        assert!(
            failed[0].contains("is for class id 46454443424139383736353433323130, not this plugin"),
            "{failed:?}"
        );

        (*plugin).destroy.unwrap()(plugin);
        (*provider).destroy.unwrap()(provider);
        std::fs::remove_file(ours).unwrap();
        std::fs::remove_file(theirs).unwrap();
    }
}

unsafe extern "C" fn append_state(
    stream: *const ClapOstream,
    buffer: *const c_void,
    size: u64,
) -> i64 {
    let stream = unsafe { &*stream };
    let bytes = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), size as usize) };
    let out = unsafe { &mut *stream.ctx.cast::<Vec<u8>>() };
    out.extend_from_slice(bytes);
    size as i64
}
