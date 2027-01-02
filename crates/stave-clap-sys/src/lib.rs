//! The raw CLAP 1.x C ABI: types, constants, extension vtables and their
//! layout assertions, hand-written against the upstream `clap.h`
//! (<https://github.com/free-audio/clap>) — no external bindings crate,
//! and no logic. `stave-clap` builds the plugin side on it; a host reads
//! the ABI from here without linking the wrapper.
//!
//! `unsafe` appears only where the ABI requires it: the `unsafe extern "C"`
//! function pointers, and `Sync` for the read-only statics a plugin hands
//! the host (descriptor, factory, entry).
//!
//! Every struct here is `#[repr(C)]` and laid out to match the C header
//! byte-for-byte. Function pointer signatures use `extern "C"` and use the
//! same nullable convention as the C side: a `None` `Option<fn>` is the
//! NULL function pointer.

#![cfg_attr(not(test), no_std)]
#![allow(non_camel_case_types)]

use core::ffi::{c_char, c_void};

pub const CLAP_VERSION_MAJOR: u32 = 1;
pub const CLAP_VERSION_MINOR: u32 = 2;
pub const CLAP_VERSION_REVISION: u32 = 1;

pub const CLAP_VERSION: ClapVersion = ClapVersion {
    major: CLAP_VERSION_MAJOR,
    minor: CLAP_VERSION_MINOR,
    revision: CLAP_VERSION_REVISION,
};

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct ClapVersion {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
}

pub type ClapId = u32;
pub const CLAP_INVALID_ID: ClapId = u32::MAX;

// ===========================================================================
// Host
// ===========================================================================

#[repr(C)]
pub struct ClapHost {
    pub clap_version: ClapVersion,
    pub host_data: *mut c_void,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub get_extension: Option<
        unsafe extern "C" fn(host: *const ClapHost, extension_id: *const c_char) -> *const c_void,
    >,
    pub request_restart: Option<unsafe extern "C" fn(host: *const ClapHost)>,
    pub request_process: Option<unsafe extern "C" fn(host: *const ClapHost)>,
    pub request_callback: Option<unsafe extern "C" fn(host: *const ClapHost)>,
}

// ===========================================================================
// Plugin descriptor & instance
// ===========================================================================

#[repr(C)]
pub struct ClapPluginDescriptor {
    pub clap_version: ClapVersion,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    /// NULL-terminated array of feature C-strings.
    pub features: *const *const c_char,
}

// SAFETY: descriptors are read-only and shared across threads (the host
// caches them). All fields are 'static C-string pointers we own.
unsafe impl Sync for ClapPluginDescriptor {}

#[repr(C)]
pub struct ClapPlugin {
    pub desc: *const ClapPluginDescriptor,
    pub plugin_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(plugin: *const ClapPlugin)>,
    pub activate: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            sample_rate: f64,
            min_frames_count: u32,
            max_frames_count: u32,
        ) -> bool,
    >,
    pub deactivate: Option<unsafe extern "C" fn(plugin: *const ClapPlugin)>,
    pub start_processing: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> bool>,
    pub stop_processing: Option<unsafe extern "C" fn(plugin: *const ClapPlugin)>,
    pub reset: Option<unsafe extern "C" fn(plugin: *const ClapPlugin)>,
    pub process: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            process: *const ClapProcess,
        ) -> ClapProcessStatus,
    >,
    pub get_extension:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, id: *const c_char) -> *const c_void>,
    pub on_main_thread: Option<unsafe extern "C" fn(plugin: *const ClapPlugin)>,
}

// ===========================================================================
// Process
// ===========================================================================

pub type ClapProcessStatus = i32;
pub const CLAP_PROCESS_ERROR: ClapProcessStatus = 0;
pub const CLAP_PROCESS_CONTINUE: ClapProcessStatus = 1;
pub const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: ClapProcessStatus = 2;
pub const CLAP_PROCESS_TAIL: ClapProcessStatus = 3;
pub const CLAP_PROCESS_SLEEP: ClapProcessStatus = 4;

#[repr(C)]
pub struct ClapAudioBuffer {
    pub data32: *mut *mut f32,
    pub data64: *mut *mut f64,
    pub channel_count: u32,
    pub latency: u32,
    pub constant_mask: u64,
}

#[repr(C)]
pub struct ClapProcess {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const ClapEventTransport,
    pub audio_inputs: *const ClapAudioBuffer,
    pub audio_outputs: *mut ClapAudioBuffer,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const ClapInputEvents,
    pub out_events: *const ClapOutputEvents,
}

// ===========================================================================
// Events
// ===========================================================================

pub const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;

pub const CLAP_EVENT_NOTE_ON: u16 = 0;
pub const CLAP_EVENT_NOTE_OFF: u16 = 1;
pub const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
pub const CLAP_EVENT_NOTE_END: u16 = 3;
pub const CLAP_EVENT_NOTE_EXPRESSION: u16 = 4;
pub const CLAP_EVENT_PARAM_VALUE: u16 = 5;
pub const CLAP_EVENT_PARAM_MOD: u16 = 6;
pub const CLAP_EVENT_PARAM_GESTURE_BEGIN: u16 = 7;
pub const CLAP_EVENT_PARAM_GESTURE_END: u16 = 8;
pub const CLAP_EVENT_TRANSPORT: u16 = 9;
pub const CLAP_EVENT_MIDI: u16 = 10;
pub const CLAP_EVENT_MIDI_SYSEX: u16 = 11;
pub const CLAP_EVENT_MIDI2: u16 = 12;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct ClapEventHeader {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub r#type: u16,
    pub flags: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct ClapEventNote {
    pub header: ClapEventHeader,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub velocity: f64,
}

/// A MIDI 1.0 message (`CLAP_EVENT_MIDI`): status and two data bytes.
#[repr(C)]
#[derive(Copy, Clone)]
pub struct ClapEventMidi {
    pub header: ClapEventHeader,
    pub port_index: u16,
    pub data: [u8; 3],
}

/// One note's expression moved (`CLAP_EVENT_NOTE_EXPRESSION`).
#[repr(C)]
#[derive(Copy, Clone)]
pub struct ClapEventNoteExpression {
    pub header: ClapEventHeader,
    pub expression_id: i32,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

pub const CLAP_NOTE_EXPRESSION_VOLUME: i32 = 0;
pub const CLAP_NOTE_EXPRESSION_PAN: i32 = 1;
pub const CLAP_NOTE_EXPRESSION_TUNING: i32 = 2;
pub const CLAP_NOTE_EXPRESSION_VIBRATO: i32 = 3;
pub const CLAP_NOTE_EXPRESSION_EXPRESSION: i32 = 4;
pub const CLAP_NOTE_EXPRESSION_BRIGHTNESS: i32 = 5;
pub const CLAP_NOTE_EXPRESSION_PRESSURE: i32 = 6;

/// A MIDI 2.0 message (`CLAP_EVENT_MIDI2`): one UMP, up to four words.
#[repr(C)]
#[derive(Copy, Clone)]
pub struct ClapEventMidi2 {
    pub header: ClapEventHeader,
    pub port_index: u16,
    pub data: [u32; 4],
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct ClapEventParamValue {
    pub header: ClapEventHeader,
    pub param_id: ClapId,
    pub cookie: *mut c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

#[repr(C)]
pub struct ClapEventTransport {
    pub header: ClapEventHeader,
    pub flags: u32,
    pub song_pos_beats: i64,
    pub song_pos_seconds: i64,
    pub tempo: f64,
    pub tempo_inc: f64,
    pub loop_start_beats: i64,
    pub loop_end_beats: i64,
    pub loop_start_seconds: i64,
    pub loop_end_seconds: i64,
    pub bar_start: i64,
    pub bar_number: i32,
    pub tsig_num: u16,
    pub tsig_denom: u16,
}

pub const CLAP_TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
pub const CLAP_TRANSPORT_HAS_BEATS_TIMELINE: u32 = 1 << 1;
pub const CLAP_TRANSPORT_HAS_SECONDS_TIMELINE: u32 = 1 << 2;
pub const CLAP_TRANSPORT_HAS_TIME_SIGNATURE: u32 = 1 << 3;
pub const CLAP_TRANSPORT_IS_PLAYING: u32 = 1 << 4;
pub const CLAP_TRANSPORT_IS_RECORDING: u32 = 1 << 5;
pub const CLAP_TRANSPORT_IS_LOOP_ACTIVE: u32 = 1 << 6;
pub const CLAP_TRANSPORT_IS_WITHIN_PRE_ROLL: u32 = 1 << 7;

/// Fixed-point seconds/beats encoding used by CLAP transports.
/// Divide by `CLAP_SECTIME_FACTOR` (1 << 31) to get a float.
pub const CLAP_SECTIME_FACTOR: f64 = (1u64 << 31) as f64;

#[repr(C)]
pub struct ClapInputEvents {
    pub ctx: *mut c_void,
    pub size: Option<unsafe extern "C" fn(list: *const ClapInputEvents) -> u32>,
    pub get: Option<
        unsafe extern "C" fn(list: *const ClapInputEvents, index: u32) -> *const ClapEventHeader,
    >,
}

#[repr(C)]
pub struct ClapOutputEvents {
    pub ctx: *mut c_void,
    pub try_push: Option<
        unsafe extern "C" fn(list: *const ClapOutputEvents, event: *const ClapEventHeader) -> bool,
    >,
}

// ===========================================================================
// Factory & entry
// ===========================================================================

pub const CLAP_PLUGIN_FACTORY_ID: &core::ffi::CStr = c"clap.plugin-factory";
pub const CLAP_PRESET_DISCOVERY_FACTORY_ID: &core::ffi::CStr = c"clap.preset-discovery-factory/2";
/// The id hosts from before CLAP 1.2 ask for.
pub const CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT: &core::ffi::CStr =
    c"clap.preset-discovery-factory/draft-2";
pub const CLAP_EXT_PRESET_LOAD: &core::ffi::CStr = c"clap.preset-load/2";
pub const CLAP_EXT_PRESET_LOAD_COMPAT: &core::ffi::CStr = c"clap.preset-load.draft/2";
pub const CLAP_PRESET_DISCOVERY_LOCATION_FILE: u32 = 0;
/// Presets inside the plugin binary; the location is null.
pub const CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN: u32 = 1;
pub const CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT: u32 = 1 << 0;
pub const CLAP_PRESET_DISCOVERY_IS_USER_CONTENT: u32 = 1 << 1;

/// A plugin in any format (`abi` "clap", "vst3", ...) a preset is for.
#[repr(C)]
pub struct ClapUniversalPluginId {
    pub abi: *const c_char,
    pub id: *const c_char,
}

#[repr(C)]
pub struct ClapPluginPresetLoad {
    pub from_location: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            location_kind: u32,
            location: *const c_char,
            load_key: *const c_char,
        ) -> bool,
    >,
}

#[repr(C)]
pub struct ClapHostPresetLoad {
    pub on_error: Option<
        unsafe extern "C" fn(
            *const ClapHost,
            u32,
            *const c_char,
            *const c_char,
            i32,
            *const c_char,
        ),
    >,
    pub loaded: Option<unsafe extern "C" fn(*const ClapHost, u32, *const c_char, *const c_char)>,
}

#[repr(C)]
pub struct ClapPresetDiscoveryMetadataReceiver {
    pub receiver_data: *mut c_void,
    pub on_error: Option<
        unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, i32, *const c_char),
    >,
    pub begin_preset: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryMetadataReceiver,
            *const c_char,
            *const c_char,
        ) -> bool,
    >,
    pub add_plugin_id: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryMetadataReceiver,
            *const ClapUniversalPluginId,
        ),
    >,
    pub set_soundpack_id:
        Option<unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char)>,
    pub set_flags: Option<unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, u32)>,
    pub add_creator:
        Option<unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char)>,
    pub set_description:
        Option<unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char)>,
    pub set_timestamps:
        Option<unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, i64, i64)>,
    pub add_feature:
        Option<unsafe extern "C" fn(*const ClapPresetDiscoveryMetadataReceiver, *const c_char)>,
    pub add_extra_info: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryMetadataReceiver,
            *const c_char,
            *const c_char,
        ),
    >,
}

#[repr(C)]
pub struct ClapPresetDiscoveryLocation {
    pub flags: u32,
    pub name: *const c_char,
    pub kind: u32,
    pub location: *const c_char,
}

#[repr(C)]
pub struct ClapPresetDiscoveryFiletype {
    pub name: *const c_char,
    pub description: *const c_char,
    pub file_extension: *const c_char,
}

#[repr(C)]
pub struct ClapPresetDiscoveryIndexer {
    pub clap_version: ClapVersion,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub indexer_data: *mut c_void,
    pub declare_filetype: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryIndexer,
            *const ClapPresetDiscoveryFiletype,
        ) -> bool,
    >,
    pub declare_location: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryIndexer,
            *const ClapPresetDiscoveryLocation,
        ) -> bool,
    >,
    pub declare_soundpack:
        Option<unsafe extern "C" fn(*const ClapPresetDiscoveryIndexer, *const c_void) -> bool>,
    pub get_extension: Option<
        unsafe extern "C" fn(*const ClapPresetDiscoveryIndexer, *const c_char) -> *const c_void,
    >,
}

#[repr(C)]
pub struct ClapPresetDiscoveryProviderDescriptor {
    pub clap_version: ClapVersion,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
}

#[repr(C)]
pub struct ClapPresetDiscoveryProvider {
    pub desc: *const ClapPresetDiscoveryProviderDescriptor,
    pub provider_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(*const ClapPresetDiscoveryProvider) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(*const ClapPresetDiscoveryProvider)>,
    pub get_metadata: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryProvider,
            u32,
            *const c_char,
            *const ClapPresetDiscoveryMetadataReceiver,
        ) -> bool,
    >,
    pub get_extension: Option<
        unsafe extern "C" fn(*const ClapPresetDiscoveryProvider, *const c_char) -> *const c_void,
    >,
}

#[repr(C)]
pub struct ClapPresetDiscoveryFactory {
    pub count: Option<unsafe extern "C" fn(*const ClapPresetDiscoveryFactory) -> u32>,
    pub get_descriptor: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryFactory,
            u32,
        ) -> *const ClapPresetDiscoveryProviderDescriptor,
    >,
    pub create: Option<
        unsafe extern "C" fn(
            *const ClapPresetDiscoveryFactory,
            *const ClapPresetDiscoveryIndexer,
            *const c_char,
        ) -> *const ClapPresetDiscoveryProvider,
    >,
}

// SAFETY: the provider descriptors and vtables are promoted read-only values.
unsafe impl Sync for ClapPresetDiscoveryProviderDescriptor {}
// SAFETY: the factory vtable contains only immutable static callbacks.
unsafe impl Sync for ClapPresetDiscoveryFactory {}

#[repr(C)]
pub struct ClapPluginFactory {
    pub get_plugin_count: Option<unsafe extern "C" fn(factory: *const ClapPluginFactory) -> u32>,
    pub get_plugin_descriptor: Option<
        unsafe extern "C" fn(
            factory: *const ClapPluginFactory,
            index: u32,
        ) -> *const ClapPluginDescriptor,
    >,
    pub create_plugin: Option<
        unsafe extern "C" fn(
            factory: *const ClapPluginFactory,
            host: *const ClapHost,
            plugin_id: *const c_char,
        ) -> *const ClapPlugin,
    >,
}

// SAFETY: the factory we ship is a 'static value with no interior mutability;
// CLAP hosts treat it as read-only.
unsafe impl Sync for ClapPluginFactory {}

#[repr(C)]
pub struct ClapPluginEntry {
    pub clap_version: ClapVersion,
    pub init: Option<unsafe extern "C" fn(plugin_path: *const c_char) -> bool>,
    pub deinit: Option<unsafe extern "C" fn()>,
    pub get_factory: Option<unsafe extern "C" fn(factory_id: *const c_char) -> *const c_void>,
}

// SAFETY: the entry struct is static-only and read by the host.
unsafe impl Sync for ClapPluginEntry {}

// ===========================================================================
// Audio-ports extension
// ===========================================================================

pub const CLAP_EXT_AUDIO_PORTS: &core::ffi::CStr = c"clap.audio-ports";
pub const CLAP_PORT_MONO: &core::ffi::CStr = c"mono";
pub const CLAP_PORT_STEREO: &core::ffi::CStr = c"stereo";

pub const CLAP_AUDIO_PORT_IS_MAIN: u32 = 1 << 0;
pub const CLAP_AUDIO_PORT_SUPPORTS_64BITS: u32 = 1 << 1;
pub const CLAP_AUDIO_PORT_PREFERS_64BITS: u32 = 1 << 2;
pub const CLAP_AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE: u32 = 1 << 3;

#[repr(C)]
pub struct ClapAudioPortInfo {
    pub id: ClapId,
    pub name: [c_char; 256],
    pub flags: u32,
    pub channel_count: u32,
    pub port_type: *const c_char,
    pub in_place_pair: ClapId,
}

#[repr(C)]
pub struct ClapPluginAudioPorts {
    pub count: Option<unsafe extern "C" fn(plugin: *const ClapPlugin, is_input: bool) -> u32>,
    pub get: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            index: u32,
            is_input: bool,
            info: *mut ClapAudioPortInfo,
        ) -> bool,
    >,
}

// ===========================================================================
// clap.params extension (host-facing parameter table)
// ===========================================================================

pub const CLAP_EXT_PARAMS: &core::ffi::CStr = c"clap.params";

pub const CLAP_PARAM_IS_STEPPED: u32 = 1 << 0;
pub const CLAP_PARAM_IS_HIDDEN: u32 = 1 << 2;
pub const CLAP_PARAM_IS_BYPASS: u32 = 1 << 4;
pub const CLAP_PARAM_IS_AUTOMATABLE: u32 = 1 << 5;

pub const CLAP_NAME_SIZE: usize = 256;

// ---------------------------------------------------------------------------
// audio-ports-config extension: the declared configuration SET.
// ---------------------------------------------------------------------------

pub const CLAP_EXT_AUDIO_PORTS_CONFIG: &core::ffi::CStr = c"clap.audio-ports-config";

/// One member of the plugin's declared configuration set
/// (clap/ext/audio-ports-config.h).
#[repr(C)]
pub struct ClapAudioPortsConfig {
    pub id: ClapId,
    pub name: [c_char; CLAP_NAME_SIZE],
    pub input_port_count: u32,
    pub output_port_count: u32,
    pub has_main_input: bool,
    pub main_input_channel_count: u32,
    pub main_input_port_type: *const c_char,
    pub has_main_output: bool,
    pub main_output_channel_count: u32,
    pub main_output_port_type: *const c_char,
}

#[repr(C)]
pub struct ClapPluginAudioPortsConfig {
    pub count: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> u32>,
    pub get: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            index: u32,
            config: *mut ClapAudioPortsConfig,
        ) -> bool,
    >,
    pub select: Option<unsafe extern "C" fn(plugin: *const ClapPlugin, config_id: ClapId) -> bool>,
}

pub const CLAP_PATH_SIZE: usize = 1024;

#[repr(C)]
pub struct ClapParamInfo {
    pub id: ClapId,
    pub flags: u32,
    pub cookie: *mut core::ffi::c_void,
    pub name: [core::ffi::c_char; CLAP_NAME_SIZE],
    pub module: [core::ffi::c_char; CLAP_PATH_SIZE],
    pub min_value: f64,
    pub max_value: f64,
    pub default_value: f64,
}

/// Plugin-side params vtable. CLAP parameter values are PLAIN (unlike
/// VST3's normalized wire values).
#[repr(C)]
pub struct ClapPluginParams {
    pub count: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> u32>,
    pub get_info: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            param_index: u32,
            info: *mut ClapParamInfo,
        ) -> bool,
    >,
    pub get_value: Option<
        unsafe extern "C" fn(plugin: *const ClapPlugin, param_id: ClapId, out: *mut f64) -> bool,
    >,
    pub value_to_text: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            param_id: ClapId,
            value: f64,
            out: *mut core::ffi::c_char,
            size: u32,
        ) -> bool,
    >,
    pub text_to_value: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            param_id: ClapId,
            text: *const core::ffi::c_char,
            out: *mut f64,
        ) -> bool,
    >,
    pub flush: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            in_events: *const ClapInputEvents,
            out_events: *const ClapOutputEvents,
        ),
    >,
}

// ===========================================================================
// clap.state extension + streams
// ===========================================================================

pub const CLAP_EXT_STATE: &core::ffi::CStr = c"clap.state";

#[repr(C)]
pub struct ClapIstream {
    pub ctx: *mut core::ffi::c_void,
    /// Returns bytes read; 0 = end of stream; < 0 = error.
    pub read: Option<
        unsafe extern "C" fn(
            stream: *const ClapIstream,
            buffer: *mut core::ffi::c_void,
            size: u64,
        ) -> i64,
    >,
}

#[repr(C)]
pub struct ClapOstream {
    pub ctx: *mut core::ffi::c_void,
    /// Returns bytes written; < 0 = error.
    pub write: Option<
        unsafe extern "C" fn(
            stream: *const ClapOstream,
            buffer: *const core::ffi::c_void,
            size: u64,
        ) -> i64,
    >,
}

#[repr(C)]
pub struct ClapPluginState {
    pub save:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, stream: *const ClapOstream) -> bool>,
    pub load:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, stream: *const ClapIstream) -> bool>,
}

/// Gesture bracket event (types CLAP_EVENT_PARAM_GESTURE_BEGIN / _END).
#[repr(C)]
pub struct ClapEventParamGesture {
    pub header: ClapEventHeader,
    pub param_id: ClapId,
}

// ===========================================================================
// clap.tail extension + transport flags
// ===========================================================================

pub const CLAP_EXT_TAIL: &core::ffi::CStr = c"clap.tail";

#[repr(C)]
pub struct ClapPluginTail {
    /// Tail length in samples; u32::MAX = infinite.
    pub get: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> u32>,
}

/// CLAP fixed-point time: 1 unit = 1/2^31 of a second or beat.
pub const CLAP_SECTIME_UNIT: f64 = 2147483648.0; // 2^31

// ===========================================================================
// clap.latency extension
// ===========================================================================

pub const CLAP_EXT_LATENCY: &core::ffi::CStr = c"clap.latency";

#[repr(C)]
pub struct ClapPluginLatency {
    /// Latency in samples the host should compensate for.
    pub get: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> u32>,
}

// ===========================================================================
// clap.log host extension
// ===========================================================================

pub const CLAP_EXT_LOG: &core::ffi::CStr = c"clap.log";

/// `clap_param_rescan_flags`: the parameter values changed (e.g. after a
/// state load); the host re-reads them.
pub const CLAP_PARAM_RESCAN_VALUES: u32 = 1 << 0;

/// The host's `clap.params` (ext/params.h).
#[repr(C)]
pub struct ClapHostParams {
    /// [main-thread]
    pub rescan: Option<unsafe extern "C" fn(host: *const ClapHost, flags: u32)>,
    /// [main-thread]
    pub clear: Option<unsafe extern "C" fn(host: *const ClapHost, param_id: ClapId, flags: u32)>,
    /// [thread-safe, !audio-thread]
    pub request_flush: Option<unsafe extern "C" fn(host: *const ClapHost)>,
}

/// `clap_log_severity`: stave_core's `Severity` discriminants.
pub type ClapLogSeverity = i32;

#[repr(C)]
pub struct ClapHostLog {
    /// [thread-safe]
    pub log: Option<
        unsafe extern "C" fn(
            host: *const ClapHost,
            severity: ClapLogSeverity,
            msg: *const core::ffi::c_char,
        ),
    >,
}

// ===========================================================================
// clap.event-registry host extension (ext/event-registry.h)
// ===========================================================================

pub const CLAP_EXT_EVENT_REGISTRY: &core::ffi::CStr = c"clap.event-registry";

/// The host's `clap.event-registry`: the id it gives an event space.
#[repr(C)]
pub struct ClapHostEventRegistry {
    /// [main-thread] `false` (and `*space_id` = `u16::MAX`) for a space
    /// the host does not know.
    pub query: Option<
        unsafe extern "C" fn(
            host: *const ClapHost,
            space_name: *const core::ffi::c_char,
            space_id: *mut u16,
        ) -> bool,
    >,
}

// ===========================================================================
// clap.gui extension (ext/gui.h)
// ===========================================================================

pub const CLAP_EXT_GUI: &core::ffi::CStr = c"clap.gui";
pub const CLAP_WINDOW_API_COCOA: &core::ffi::CStr = c"cocoa";
pub const CLAP_WINDOW_API_WIN32: &core::ffi::CStr = c"win32";
pub const CLAP_WINDOW_API_X11: &core::ffi::CStr = c"x11";

/// The platform window a host embeds a plugin's GUI in.
#[repr(C)]
#[derive(Copy, Clone)]
pub union ClapWindowHandle {
    /// `clap_nsview`: an NSView.
    pub cocoa: *mut c_void,
    /// `clap_xwnd`: an X11 window id (`unsigned long`).
    pub x11: core::ffi::c_ulong,
    /// `clap_hwnd`.
    pub win32: *mut c_void,
    pub ptr: *mut c_void,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct ClapWindow {
    pub api: *const c_char,
    pub handle: ClapWindowHandle,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct ClapGuiResizeHints {
    pub can_resize_horizontally: bool,
    pub can_resize_vertically: bool,
    pub preserve_aspect_ratio: bool,
    pub aspect_ratio_width: u32,
    pub aspect_ratio_height: u32,
}

/// The plugin's `clap.gui`. Every function is [main-thread].
#[repr(C)]
pub struct ClapPluginGui {
    pub is_api_supported: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            api: *const c_char,
            is_floating: bool,
        ) -> bool,
    >,
    pub get_preferred_api: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            api: *mut *const c_char,
            is_floating: *mut bool,
        ) -> bool,
    >,
    pub create: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            api: *const c_char,
            is_floating: bool,
        ) -> bool,
    >,
    pub destroy: Option<unsafe extern "C" fn(plugin: *const ClapPlugin)>,
    pub set_scale: Option<unsafe extern "C" fn(plugin: *const ClapPlugin, scale: f64) -> bool>,
    pub get_size: Option<
        unsafe extern "C" fn(plugin: *const ClapPlugin, width: *mut u32, height: *mut u32) -> bool,
    >,
    pub can_resize: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> bool>,
    pub get_resize_hints: Option<
        unsafe extern "C" fn(plugin: *const ClapPlugin, hints: *mut ClapGuiResizeHints) -> bool,
    >,
    pub adjust_size: Option<
        unsafe extern "C" fn(plugin: *const ClapPlugin, width: *mut u32, height: *mut u32) -> bool,
    >,
    pub set_size:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, width: u32, height: u32) -> bool>,
    pub set_parent:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, window: *const ClapWindow) -> bool>,
    pub set_transient:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, window: *const ClapWindow) -> bool>,
    pub suggest_title:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, title: *const c_char)>,
    pub show: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> bool>,
    pub hide: Option<unsafe extern "C" fn(plugin: *const ClapPlugin) -> bool>,
}

// ===========================================================================
// clap.timer-support and clap.posix-fd-support (ext/timer-support.h,
// ext/posix-fd-support.h): how an X11 GUI joins the host's run loop
// ===========================================================================

pub const CLAP_EXT_TIMER_SUPPORT: &core::ffi::CStr = c"clap.timer-support";
pub const CLAP_EXT_POSIX_FD_SUPPORT: &core::ffi::CStr = c"clap.posix-fd-support";
pub const CLAP_POSIX_FD_READ: u32 = 1 << 0;
pub const CLAP_POSIX_FD_WRITE: u32 = 1 << 1;
pub const CLAP_POSIX_FD_ERROR: u32 = 1 << 2;

/// The plugin's `clap.timer-support`. [main-thread]
#[repr(C)]
pub struct ClapPluginTimerSupport {
    pub on_timer: Option<unsafe extern "C" fn(plugin: *const ClapPlugin, timer_id: ClapId)>,
}

/// The host's `clap.timer-support`. [main-thread]
#[repr(C)]
pub struct ClapHostTimerSupport {
    pub register_timer: Option<
        unsafe extern "C" fn(host: *const ClapHost, period_ms: u32, timer_id: *mut ClapId) -> bool,
    >,
    pub unregister_timer:
        Option<unsafe extern "C" fn(host: *const ClapHost, timer_id: ClapId) -> bool>,
}

/// The plugin's `clap.posix-fd-support`. [main-thread]
#[repr(C)]
pub struct ClapPluginPosixFdSupport {
    pub on_fd:
        Option<unsafe extern "C" fn(plugin: *const ClapPlugin, fd: core::ffi::c_int, flags: u32)>,
}

/// The host's `clap.posix-fd-support`. [main-thread]
#[repr(C)]
pub struct ClapHostPosixFdSupport {
    pub register_fd: Option<
        unsafe extern "C" fn(host: *const ClapHost, fd: core::ffi::c_int, flags: u32) -> bool,
    >,
    pub modify_fd: Option<
        unsafe extern "C" fn(host: *const ClapHost, fd: core::ffi::c_int, flags: u32) -> bool,
    >,
    pub unregister_fd:
        Option<unsafe extern "C" fn(host: *const ClapHost, fd: core::ffi::c_int) -> bool>,
}

// ===========================================================================
// clap.note-ports extension (ext/note-ports.h)
// ===========================================================================

pub const CLAP_EXT_NOTE_PORTS: &core::ffi::CStr = c"clap.note-ports";

/// `clap_note_dialect`: CLAP note events.
pub const CLAP_NOTE_DIALECT_CLAP: u32 = 1 << 0;
pub const CLAP_NOTE_DIALECT_MIDI: u32 = 1 << 1;
pub const CLAP_NOTE_DIALECT_MIDI_MPE: u32 = 1 << 2;
pub const CLAP_NOTE_DIALECT_MIDI2: u32 = 1 << 3;

#[repr(C)]
pub struct ClapNotePortInfo {
    pub id: ClapId,
    pub supported_dialects: u32,
    pub preferred_dialect: u32,
    pub name: [c_char; CLAP_NAME_SIZE],
}

/// The plugin's `clap.note-ports`. [main-thread]
#[repr(C)]
pub struct ClapPluginNotePorts {
    pub count: Option<unsafe extern "C" fn(plugin: *const ClapPlugin, is_input: bool) -> u32>,
    pub get: Option<
        unsafe extern "C" fn(
            plugin: *const ClapPlugin,
            index: u32,
            is_input: bool,
            info: *mut ClapNotePortInfo,
        ) -> bool,
    >,
}

// The C layouts, measured from clap.h (sizeof/_Alignof on
// aarch64-apple-darwin). A mirror that drifts is a memory-safety bug
// against every host, so it fails the build.
const _: () = {
    use core::mem::{align_of, size_of};
    macro_rules! layout {
        ($($t:ty => $size:expr, $align:expr;)*) => {
            $(assert!(size_of::<$t>() == $size && align_of::<$t>() == $align);)*
        };
    }
    layout! {
        ClapVersion => 12, 4;
        ClapHost => 88, 8;
        ClapPluginDescriptor => 88, 8;
        ClapPlugin => 96, 8;
        ClapAudioBuffer => 32, 8;
        ClapProcess => 64, 8;
        ClapEventHeader => 16, 4;
        ClapEventNote => 40, 8;
        ClapEventMidi => 24, 4;
        ClapEventNoteExpression => 40, 8;
        ClapEventMidi2 => 36, 4;
        ClapEventParamValue => 56, 8;
        ClapEventTransport => 104, 8;
        ClapInputEvents => 24, 8;
        ClapOutputEvents => 16, 8;
        ClapPluginFactory => 24, 8;
        ClapPluginEntry => 40, 8;
        ClapAudioPortInfo => 288, 8;
        ClapPluginAudioPorts => 16, 8;
        ClapAudioPortsConfig => 304, 8;
        ClapPluginAudioPortsConfig => 24, 8;
        ClapParamInfo => 1320, 8;
        ClapPluginParams => 48, 8;
        ClapIstream => 16, 8;
        ClapOstream => 16, 8;
        ClapPluginState => 16, 8;
        ClapEventParamGesture => 20, 4;
        ClapPluginTail => 8, 8;
        ClapPluginLatency => 8, 8;
        ClapHostLog => 8, 8;
        ClapHostParams => 24, 8;
        ClapHostEventRegistry => 8, 8;
        ClapWindow => 16, 8;
        ClapGuiResizeHints => 12, 4;
        ClapPluginGui => 120, 8;
        ClapNotePortInfo => 268, 4;
        ClapPluginNotePorts => 16, 8;
        ClapPluginTimerSupport => 8, 8;
        ClapHostTimerSupport => 16, 8;
        ClapPluginPosixFdSupport => 8, 8;
        ClapHostPosixFdSupport => 24, 8;
        ClapUniversalPluginId => 16, 8;
        ClapPluginPresetLoad => 8, 8;
        ClapHostPresetLoad => 16, 8;
        ClapPresetDiscoveryLocation => 32, 8;
        ClapPresetDiscoveryFiletype => 24, 8;
        ClapPresetDiscoveryMetadataReceiver => 88, 8;
        ClapPresetDiscoveryIndexer => 88, 8;
        ClapPresetDiscoveryProviderDescriptor => 40, 8;
        ClapPresetDiscoveryProvider => 48, 8;
        ClapPresetDiscoveryFactory => 24, 8;
    }
};
