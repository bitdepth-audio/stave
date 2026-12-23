//! The load sequence: entry → plugin factory → the first plugin →
//! instance (host extensions offered) → audio ports and params read →
//! activate at the host's rate and block size → start processing.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clack_extensions::audio_ports::{AudioPortFlags, AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::latency::PluginLatency;
use clack_extensions::note_ports::{NoteDialect, NotePortInfoBuffer, PluginNotePorts};
use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags, PluginParams};
use clack_extensions::state::PluginState;
use clack_extensions::tail::{PluginTail, TailLength};
use clack_host::entry::EntryDescriptor;
use clack_host::prelude::*;
use clap_sys::ext::thread_pool::{clap_plugin_thread_pool, CLAP_EXT_THREAD_POOL};

use super::audio_io::{AudioIo, PortSet};
use super::control::ClapPort;
use super::events::EventQueue;
use super::host::{Exec, HostAudio, HostMain, HostShared, StaveClapHost};
use super::instance::{ClapInfo, ClapInstance};
use super::processor::{ClapProcessor, ClapStats};
use crate::config::HostConfig;
use crate::instance::{Layout, Tail};
use crate::param::{ParamFlags, ParamId};
use crate::realtime::{ParamInfo, Reported};

/// Why a CLAP plugin would not open.
#[derive(Debug, thiserror::Error)]
pub enum ClapError {
    #[error("could not load the CLAP entry: {0}")]
    Entry(String),
    #[error("the entry has no plugin factory")]
    NoFactory,
    #[error("the factory lists no plugin")]
    NoPlugin,
    #[error("invalid stave controller description: {0}")]
    Controls(String),
    #[error("{call} failed: {reason}")]
    Plugin { call: &'static str, reason: String },
}

/// The room for events (notes + changes) one block can carry.
const EVENT_CAPACITY: usize = 1024;
/// Discrete params with at most this many positions get step names.
const MAX_NAMED_STEPS: u32 = 64;

impl ClapInstance {
    /// Load a `.clap` bundle (macOS) or library and open its first plugin.
    pub fn open(path: &Path, config: HostConfig) -> Result<Self, ClapError> {
        // SAFETY: loading runs the library's initialisers and `clap_entry.init`;
        // a CLAP file is trusted to be a CLAP plugin, as every host does.
        let entry =
            unsafe { PluginEntry::load(path) }.map_err(|e| ClapError::Entry(e.to_string()))?;
        build(entry, Some(path.to_path_buf()), config)
    }

    /// Host a statically linked `clap_entry` (tests, embedders).
    pub fn from_entry(
        entry: &'static EntryDescriptor,
        config: HostConfig,
    ) -> Result<Self, ClapError> {
        // SAFETY: as `open`, for an entry linked into this process.
        let entry = unsafe { PluginEntry::load_from_raw(entry, c"") }
            .map_err(|e| ClapError::Entry(e.to_string()))?;
        build(entry, None, config)
    }
}

fn call(call: &'static str) -> impl Fn(PluginInstanceError) -> ClapError {
    move |e| ClapError::Plugin {
        call,
        reason: e.to_string(),
    }
}

fn build(
    entry: PluginEntry,
    path: Option<PathBuf>,
    config: HostConfig,
) -> Result<ClapInstance, ClapError> {
    let factory = entry.get_plugin_factory().ok_or(ClapError::NoFactory)?;
    let desc = factory
        .plugin_descriptors()
        .next()
        .ok_or(ClapError::NoPlugin)?;
    let text = |s: Option<&std::ffi::CStr>| {
        s.map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let info = ClapInfo {
        path,
        id: text(desc.id()),
        name: text(desc.name()),
        vendor: text(desc.vendor()),
    };
    let id = CString::new(info.id.clone()).map_err(|_| ClapError::NoPlugin)?;
    let host = HostInfo::new(
        "stave-host",
        "stave",
        "https://github.com/bitdepth-audio/stave",
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|_| ClapError::NoPlugin)?;
    let mut instance = PluginInstance::<StaveClapHost>::new(
        |_| HostShared::new(),
        |s| HostMain::new(s),
        &entry,
        &id,
        &host,
    )
    .map_err(call("create_plugin"))?;

    let shared = instance.plugin_shared_handle();
    let params_ext: Option<PluginParams> = shared.get_extension();
    let latency_ext: Option<PluginLatency> = shared.get_extension();
    let tail_ext: Option<PluginTail> = shared.get_extension();
    let state_ext: Option<PluginState> = shared.get_extension();
    let ports_ext: Option<PluginAudioPorts> = shared.get_extension();
    let note_ports_ext: Option<PluginNotePorts> = shared.get_extension();
    let raw = instance.raw_instance() as *const clap_sys::plugin::clap_plugin;
    let controls = read_stave_controls(raw)?;
    let exec = thread_pool_exec(raw);

    let (ins, outs) = ports_ext.map_or_else(Default::default, |ext| {
        (
            ports(&ext, &mut instance, true),
            ports(&ext, &mut instance, false),
        )
    });
    let midi_only = note_ports_ext.is_some_and(|ext| takes_only_midi(&ext, &mut instance));
    let params = params_ext.map_or_else(Vec::new, |ext| read_params(&ext, &mut instance));
    let ids: Arc<[Option<ClapId>]> = params.iter().map(|p| ClapId::from_raw(p.id.0)).collect();
    let params: Arc<[ParamInfo]> = params.into();

    let max_block = config.max_block.get();
    let audio_config = PluginAudioConfiguration {
        sample_rate: config.sample_rate.hz(),
        min_frames_count: 1,
        max_frames_count: u32::try_from(max_block).unwrap_or(u32::MAX),
    };
    let stopped = instance
        .activate(
            move |shared, _| HostAudio::new(shared, raw, exec),
            audio_config,
        )
        .map_err(call("activate"))?;
    let mut processor = stopped.start_processing().map_err(|e| ClapError::Plugin {
        call: "start_processing",
        reason: e.to_string(),
    })?;

    let latency = latency_ext.map_or(0, |ext| ext.get(&mut instance.plugin_handle()));
    let tail = tail_ext.map_or(Tail::Samples(0), |ext| {
        match ext.get(&processor.plugin_handle()) {
            TailLength::Infinite => Tail::Infinite,
            TailLength::Finite(n) => Tail::Samples(n),
        }
    });
    let reported = Arc::new(Reported::new(latency, tail));
    let layout = Layout {
        inputs: ins.main_channels(),
        outputs: outs.main_channels(),
        sample_rate: config.sample_rate.hz(),
        max_block,
    };
    Ok(ClapInstance {
        info,
        processor: ClapProcessor {
            processor,
            layout,
            io: AudioIo::new(&ins, &outs, max_block),
            events: EventQueue::new(EVENT_CAPACITY).midi_only(midi_only),
            ids: Arc::clone(&ids),
            params: Arc::clone(&params),
            params_ext,
            tail_ext,
            reported: Arc::clone(&reported),
            steady: 0,
            stats: ClapStats::default(),
        },
        port: std::cell::RefCell::new(ClapPort {
            instance,
            ids,
            params_ext,
            latency_ext,
            state_ext,
            reported,
        }),
        params,
        controls,
        chunk_events: Vec::with_capacity(EVENT_CAPACITY),
    })
}

#[repr(C)]
struct StaveControlsExtension {
    get: Option<
        unsafe extern "C" fn(
            plugin: *const clap_sys::plugin::clap_plugin,
            buf: *mut u8,
            cap: u32,
        ) -> u32,
    >,
}

fn read_stave_controls(
    raw: *const clap_sys::plugin::clap_plugin,
) -> Result<Option<stave_core::controls::Controls>, ClapError> {
    // SAFETY: the live plugin owns its extension vtable until destruction.
    unsafe {
        let Some(get_extension) = (*raw).get_extension else {
            return Ok(None);
        };
        let ext = get_extension(raw, c"com.bitdepth.stave.controls/1".as_ptr())
            .cast::<StaveControlsExtension>();
        let Some(ext) = ext.as_ref() else {
            return Ok(None);
        };
        let Some(get) = ext.get else { return Ok(None) };
        let len = get(raw, std::ptr::null_mut(), 0) as usize;
        if len == 0 {
            return Err(ClapError::Controls(
                "extension returned an empty payload".into(),
            ));
        }
        let mut bytes = vec![0; len];
        let copied = get(
            raw,
            bytes.as_mut_ptr(),
            u32::try_from(len).unwrap_or(u32::MAX),
        ) as usize;
        if copied != len {
            return Err(ClapError::Controls(format!(
                "extension size changed from {len} to {copied}"
            )));
        }
        stave_core::controls::decode(&bytes)
            .map(Some)
            .map_err(|error| ClapError::Controls(format!("{error:?}")))
    }
}

/// The plugin's `thread-pool.exec`, if it offers the extension.
fn thread_pool_exec(raw: *const clap_sys::plugin::clap_plugin) -> Option<Exec> {
    // SAFETY: `raw` is the live, initialised plugin; `get_extension` is a
    // thread-safe call that returns null or the extension's struct, which
    // lives as long as the plugin.
    unsafe {
        let get = (*raw).get_extension?;
        let ext = get(raw, CLAP_EXT_THREAD_POOL.as_ptr()).cast::<clap_plugin_thread_pool>();
        ext.as_ref()?.exec
    }
}

/// One direction's audio ports: channel counts, and which is main (the
/// flagged one, else the first).
/// Whether the plugin's first note input speaks MIDI but not CLAP's note
/// events (its notes, and MPE, go as `CLAP_EVENT_MIDI`).
fn takes_only_midi(ext: &PluginNotePorts, instance: &mut PluginInstance<StaveClapHost>) -> bool {
    let mut handle = instance.plugin_handle();
    let mut buffer = NotePortInfoBuffer::new();
    if ext.count(&mut handle, true) == 0 {
        return false;
    }
    ext.get(&mut handle, 0, true, &mut buffer)
        .is_some_and(|port| {
            !port.supported_dialects.supports(NoteDialect::Clap)
                && port.supported_dialects.supports(NoteDialect::Midi)
        })
}

fn ports(
    ext: &PluginAudioPorts,
    instance: &mut PluginInstance<StaveClapHost>,
    is_input: bool,
) -> PortSet {
    let mut handle = instance.plugin_handle();
    let mut buffer = AudioPortInfoBuffer::default();
    let mut set = PortSet::default();
    for i in 0..ext.count(&mut handle, is_input) {
        let Some(port) = ext.get(&mut handle, i, is_input, &mut buffer) else {
            continue;
        };
        if port.flags.contains(AudioPortFlags::IS_MAIN) && set.main.is_none() {
            set.main = Some(set.channels.len());
        }
        set.channels.push(port.channel_count);
    }
    if set.main.is_none() && !set.channels.is_empty() {
        set.main = Some(0);
    }
    set
}

/// Every param, in the plugin's index order.
fn read_params(ext: &PluginParams, instance: &mut PluginInstance<StaveClapHost>) -> Vec<ParamInfo> {
    let mut handle = instance.plugin_handle();
    let mut buffer = ParamInfoBuffer::new();
    let mut out = Vec::new();
    for i in 0..ext.count(&mut handle) {
        let Some(p) = ext.get_info(&mut handle, i, &mut buffer) else {
            continue;
        };
        let (id, flags, min, max, default) =
            (p.id, p.flags, p.min_value, p.max_value, p.default_value);
        let name = String::from_utf8_lossy(p.name).into_owned();
        let group = String::from_utf8_lossy(p.module).into_owned();
        let step_count = if flags.contains(ParamInfoFlags::IS_STEPPED) {
            ((max - min).round().max(0.0) as u32).saturating_add(1)
        } else {
            0
        };
        let step_names = if (2..=MAX_NAMED_STEPS).contains(&step_count) {
            (0..step_count)
                .map(|k| {
                    let mut text = [std::mem::MaybeUninit::<u8>::uninit(); 256];
                    ext.value_to_text(&mut handle, id, min + f64::from(k), &mut text)
                        .map(|t| String::from_utf8_lossy(t).into_owned())
                        .unwrap_or_default()
                })
                .collect()
        } else {
            Vec::new()
        };
        out.push(ParamInfo {
            id: ParamId(id.get()),
            name,
            group,
            unit: String::new(),
            min,
            max,
            default,
            step_count,
            step_names,
            flags: ParamFlags {
                bypass: flags.contains(ParamInfoFlags::IS_BYPASS),
                non_automatable: !flags.contains(ParamInfoFlags::IS_AUTOMATABLE),
                hidden: flags.contains(ParamInfoFlags::IS_HIDDEN),
            },
            read_only: flags.contains(ParamInfoFlags::IS_READONLY),
            program: false,
        });
    }
    out
}
