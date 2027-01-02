//! The host side clack calls back into: one shared handler (any thread),
//! one main-thread handler, one audio-processor handler, and the host
//! extensions stave offers a CLAP plugin:
//!
//! - `thread-check`: main = the thread the plugin's main-thread half
//!   lives on; audio = any thread inside our `process` or one of its
//!   `thread-pool` tasks ([`thread_role`](super::thread_role)).
//! - `thread-pool`: `request_exec` runs the plugin's tasks on the
//!   engine's [`TaskPool`] lent through
//!   [`Block::pool`](crate::realtime::Block); valid only
//!   during `process`, never re-entrantly; `false` without a pool.
//! - `latency`, `tail`, `params`, `state`, `log`: flags the controller
//!   polls (see [`Notices`](crate::realtime::Notices)).
//! - `event-registry`: one space, stave's harmony
//!   ([`HarmonyContext::CLAP_EVENT_SPACE`], id [`HARMONY_SPACE`]), which
//!   [`Block::harmony`](crate::realtime::Block) is sent in.
//! - `preset-load`: the reason a plugin gives for refusing a preset,
//!   kept for the `from_location` call that asked.

use std::sync::atomic::{AtomicBool, Ordering};

use std::ffi::CStr;

use clack_extensions::event_registry::{HostEventRegistry, HostEventRegistryImpl};
use clack_extensions::latency::{HostLatency, HostLatencyImpl};
use clack_extensions::log::{HostLog, HostLogImpl, LogSeverity};
use clack_extensions::params::{
    HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamRescanFlags,
};
use clack_extensions::preset_discovery::preset_data::Location;
use clack_extensions::preset_discovery::{HostPresetLoad, HostPresetLoadImpl};
use clack_extensions::state::{HostState, HostStateImpl};
use clack_extensions::tail::{HostTail, HostTailImpl};
use clack_extensions::thread_check::{HostThreadCheck, HostThreadCheckImpl};
use clack_extensions::thread_pool::{HostThreadPool, HostThreadPoolImpl};
use clack_host::events::spaces::EventSpaceId;
use clack_host::prelude::*;
use clap_sys::plugin::clap_plugin;
use stave_core::HarmonyContext;

use super::thread_role::{in_audio, AudioScope, MainThread};
use crate::realtime::TaskPool;

/// stave's CLAP host (the type clack's handlers hang off).
pub(crate) struct StaveClapHost;

impl HostHandlers for StaveClapHost {
    type Shared<'a> = HostShared;
    type MainThread<'a> = HostMain<'a>;
    type AudioProcessor<'a> = HostAudio<'a>;

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &HostShared) {
        builder
            .register::<HostThreadCheck>()
            .register::<HostThreadPool>()
            .register::<HostLatency>()
            .register::<HostTail>()
            .register::<HostParams>()
            .register::<HostState>()
            .register::<HostPresetLoad>()
            .register::<HostLog>()
            .register::<HostEventRegistry>();
    }
}

/// The id `event-registry` gives [`HarmonyContext::CLAP_EVENT_SPACE`]
/// (any id but core's 0 and the invalid `u16::MAX`; fixed, so stable).
pub(crate) const HARMONY_SPACE: u16 = 0x4264;

/// Requests a plugin made, waiting for the main thread to see them.
#[derive(Debug, Default)]
pub(crate) struct Flags {
    pub latency: AtomicBool,
    /// `tail.changed`: the processor re-reads the tail (an audio-thread call).
    pub tail: AtomicBool,
    /// The processor saw the tail change: the controller reports it.
    pub tail_notice: AtomicBool,
    pub params: AtomicBool,
    pub restart: AtomicBool,
    /// `request_callback`: run `on_main_thread` at the next poll.
    pub callback: AtomicBool,
}

impl Flags {
    pub fn take(flag: &AtomicBool) -> bool {
        flag.swap(false, Ordering::AcqRel)
    }

    fn raise(flag: &AtomicBool) {
        flag.store(true, Ordering::Release);
    }
}

/// What every thread may touch.
pub(crate) struct HostShared {
    pub main: MainThread,
    pub flags: Flags,
}

impl HostShared {
    pub fn new() -> Self {
        Self {
            main: MainThread::here(),
            flags: Flags::default(),
        }
    }
}

impl SharedHandler<'_> for HostShared {
    fn request_restart(&self) {
        Flags::raise(&self.flags.restart);
    }

    /// The engine processes continuously; nothing to wake.
    fn request_process(&self) {}

    /// Flagged; the control's next poll (main thread) calls the plugin's
    /// `on_main_thread` (clack's own doc here links a path rustdoc cannot
    /// resolve from this crate).
    fn request_callback(&self) {
        Flags::raise(&self.flags.callback);
    }
}

impl HostThreadCheckImpl for HostShared {
    fn is_main_thread(&self) -> bool {
        self.main.is_current()
    }

    fn is_audio_thread(&self) -> bool {
        in_audio()
    }
}

impl HostLogImpl for HostShared {
    /// Warnings and worse to stderr, never from the audio role (printing
    /// locks and allocates).
    fn log(&self, severity: LogSeverity, message: &str) {
        let loud = matches!(
            severity,
            LogSeverity::Warning
                | LogSeverity::Error
                | LogSeverity::Fatal
                | LogSeverity::HostMisbehaving
                | LogSeverity::PluginMisbehaving
        );
        if loud && !in_audio() {
            eprintln!("clap plugin [{severity:?}]: {message}");
        }
    }
}

impl HostParamsImplShared for HostShared {
    /// Changes arrive with the next `process` anyway (the engine always
    /// processes), so a flush request needs nothing more.
    fn request_flush(&self) {}
}

/// The main-thread handler.
pub(crate) struct HostMain<'a> {
    shared: &'a HostShared,
    /// `preset-load.on_error`'s message, until the load that caused it
    /// takes it.
    pub preset_error: Option<String>,
}

impl<'a> HostMain<'a> {
    pub fn new(shared: &'a HostShared) -> Self {
        Self {
            shared,
            preset_error: None,
        }
    }
}

impl<'a> MainThreadHandler<'a> for HostMain<'a> {}

// SAFETY: one fixed id for one name, never core's or the invalid id.
unsafe impl HostEventRegistryImpl for HostMain<'_> {
    fn query(&self, space_name: &CStr) -> Option<EventSpaceId> {
        (space_name == HarmonyContext::CLAP_EVENT_SPACE)
            .then(|| EventSpaceId::new(HARMONY_SPACE))
            .flatten()
    }
}

impl HostLatencyImpl for HostMain<'_> {
    fn changed(&mut self) {
        Flags::raise(&self.shared.flags.latency);
    }
}

impl HostParamsImplMainThread for HostMain<'_> {
    fn rescan(&mut self, _flags: ParamRescanFlags) {
        Flags::raise(&self.shared.flags.params);
    }

    fn clear(&mut self, _param_id: ClapId, _flags: ParamClearFlags) {}
}

impl HostStateImpl for HostMain<'_> {
    fn mark_dirty(&mut self) {}
}

impl HostPresetLoadImpl for HostMain<'_> {
    fn on_error(
        &mut self,
        _location: Location,
        _load_key: Option<&std::ffi::CStr>,
        _os_error: i32,
        message: Option<&std::ffi::CStr>,
    ) {
        self.preset_error = Some(message.map_or_else(
            || "the plugin gave no reason".into(),
            |m| m.to_string_lossy().into_owned(),
        ));
    }

    fn loaded(&mut self, _location: Location, _load_key: Option<&std::ffi::CStr>) {}
}

/// The plugin's `clap_plugin_thread_pool.exec`.
pub(crate) type Exec = unsafe extern "C" fn(*const clap_plugin, u32);

/// The audio-thread handler: the thread pool's state.
pub(crate) struct HostAudio<'a> {
    shared: &'a HostShared,
    plugin: *const clap_plugin,
    exec: Option<Exec>,
    /// The engine's pool, set for the length of one `process` call.
    pool: Option<*const (dyn TaskPool + 'static)>,
    /// Inside a batch: a nested `request_exec` is refused.
    busy: bool,
}

// SAFETY: the plugin pointer is the instance this processor belongs to
// (CLAP lets its audio role move between threads) and the pool pointer is
// only set while the `process` call that lent it is running on this
// handler's thread.
unsafe impl Send for HostAudio<'_> {}

impl<'a> AudioProcessorHandler<'a> for HostAudio<'a> {}

impl<'a> HostAudio<'a> {
    pub fn new(shared: &'a HostShared, plugin: *const clap_plugin, exec: Option<Exec>) -> Self {
        Self {
            shared,
            plugin,
            exec,
            pool: None,
            busy: false,
        }
    }

    /// Lend `pool` until [`Self::end_process`].
    ///
    /// # Safety
    /// `end_process` is called before the pool's borrow ends.
    pub unsafe fn begin_process(&mut self, pool: Option<&dyn TaskPool>) {
        // SAFETY: erases the borrow's lifetime; the caller clears it
        // before the borrow ends.
        self.pool = pool.map(|p| unsafe {
            std::mem::transmute::<*const (dyn TaskPool + '_), *const (dyn TaskPool + 'static)>(p)
        });
    }

    pub fn end_process(&mut self) {
        self.pool = None;
    }
}

/// The plugin pointer, shared with the pool's workers for one batch.
struct PluginPtr(*const clap_plugin);
// SAFETY: CLAP's `thread-pool.exec` is called from the host's pool
// threads by design; the plugin is alive for the whole batch (the
// `process` call that requested it is blocked on it).
unsafe impl Sync for PluginPtr {}

impl PluginPtr {
    /// Read through `&self`, so a closure captures the `Sync` wrapper,
    /// not the raw pointer field.
    fn get(&self) -> *const clap_plugin {
        self.0
    }
}

impl HostThreadPoolImpl for HostAudio<'_> {
    fn request_exec(&mut self, task_count: u32) -> Result<(), HostError> {
        let (Some(pool), Some(exec)) = (self.pool, self.exec) else {
            return Err(HostError::Message("no thread pool for this process call"));
        };
        if self.busy {
            return Err(HostError::Message("request_exec inside a thread-pool task"));
        }
        self.busy = true;
        let plugin = PluginPtr(self.plugin);
        let task = |i: u32| {
            let _audio = AudioScope::enter();
            // SAFETY: the plugin's own exec, for a task index it asked for.
            unsafe { exec(plugin.get(), i) };
        };
        // SAFETY: `begin_process` set it from a borrow that outlives this
        // `process` call, inside which the plugin is calling us.
        let ran = unsafe { &*pool }.run(task_count, &task);
        self.busy = false;
        if ran {
            Ok(())
        } else {
            Err(HostError::Message("the pool refused the batch"))
        }
    }
}

impl HostTailImpl for HostAudio<'_> {
    fn changed(&mut self) {
        Flags::raise(&self.shared.flags.tail);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    /// A pool of `workers` scoped threads plus the caller, pulling task
    /// indices from a shared counter: the shape an engine's pool has.
    struct ScopedPool {
        workers: usize,
    }

    impl TaskPool for ScopedPool {
        fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) -> bool {
            let next = AtomicU32::new(0);
            let work = || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= tasks {
                    break;
                }
                f(i);
            };
            std::thread::scope(|s| {
                for _ in 0..self.workers {
                    s.spawn(work);
                }
                work(); // the calling thread takes part
            });
            true
        }
    }

    /// What the fake plugin's `exec` saw: a hit per task, and whether
    /// every task ran in the audio role.
    #[derive(Default)]
    struct Seen {
        hits: [AtomicU32; 8],
        outside_audio: AtomicU32,
    }

    unsafe extern "C" fn exec(plugin: *const clap_plugin, task: u32) {
        // SAFETY: the tests pass a `Seen` as the plugin pointer.
        let seen = unsafe { &*plugin.cast::<Seen>() };
        seen.hits[task as usize].fetch_add(1, Ordering::Relaxed);
        if !in_audio() {
            seen.outside_audio.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn request_exec_runs_every_task_once_on_the_lent_pool() {
        let shared = HostShared::new();
        let seen = Seen::default();
        let mut audio = HostAudio::new(&shared, (&seen as *const Seen).cast(), Some(exec));
        assert!(audio.request_exec(8).is_err(), "no pool outside process");
        let pool = ScopedPool { workers: 3 };
        // SAFETY: ended below, while `pool` lives.
        unsafe { audio.begin_process(Some(&pool)) };
        assert!(audio.request_exec(8).is_ok());
        audio.end_process();
        assert!(seen.hits.iter().all(|h| h.load(Ordering::Relaxed) == 1));
        assert_eq!(
            seen.outside_audio.load(Ordering::Relaxed),
            0,
            "pool workers hold the audio role"
        );
        assert!(
            audio.request_exec(8).is_err(),
            "the pool is not kept past process"
        );
    }

    #[test]
    fn request_exec_is_refused_without_a_pool_or_re_entrantly() {
        let shared = HostShared::new();
        let seen = Seen::default();
        let mut audio = HostAudio::new(&shared, (&seen as *const Seen).cast(), Some(exec));
        // SAFETY: no pool lent.
        unsafe { audio.begin_process(None) };
        assert!(audio.request_exec(1).is_err());
        let pool = ScopedPool { workers: 0 };
        // SAFETY: ended below, while `pool` lives.
        unsafe { audio.begin_process(Some(&pool)) };
        audio.busy = true;
        assert!(audio.request_exec(1).is_err(), "nested in a batch");
        audio.busy = false;
        audio.end_process();
        assert_eq!(seen.hits[0].load(Ordering::Relaxed), 0);
        let mut no_ext = HostAudio::new(&shared, std::ptr::null(), None);
        // SAFETY: ended below, while `pool` lives.
        unsafe { no_ext.begin_process(Some(&pool)) };
        assert!(
            no_ext.request_exec(1).is_err(),
            "a plugin without thread-pool.exec"
        );
        no_ext.end_process();
    }

    #[test]
    fn thread_check_answers_by_role() {
        let shared = HostShared::new();
        assert!(shared.is_main_thread() && !shared.is_audio_thread());
        {
            let _audio = AudioScope::enter();
            assert!(!shared.is_main_thread() && shared.is_audio_thread());
        }
        std::thread::scope(|s| {
            s.spawn(|| assert!(!shared.is_main_thread() && !shared.is_audio_thread()));
        });
    }
}
