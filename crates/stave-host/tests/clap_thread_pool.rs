//! CLAP's `thread-pool` and `thread-check` end to end, through clack's
//! wrapper, on a minimal plugin written against the raw ABI here: its
//! `process` asks the host to run four tasks, and its tasks and process
//! ask the host which thread role they hold.
//!
//! The plugin is the smallest CLAP the host accepts: one factory, one
//! plugin, one mono audio port each way, the `thread-pool` extension.

// Every `unsafe` block here is the plugin side of the C ABI: it reads the
// pointers the host passes under clap.h's contract.
#![allow(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void, CStr};
use std::num::NonZeroUsize;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use clap_sys::entry::clap_plugin_entry;
use clap_sys::ext::audio_ports::{
    clap_audio_port_info, clap_plugin_audio_ports, CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS,
    CLAP_PORT_MONO,
};
use clap_sys::ext::thread_check::{clap_host_thread_check, CLAP_EXT_THREAD_CHECK};
use clap_sys::ext::thread_pool::{
    clap_host_thread_pool, clap_plugin_thread_pool, CLAP_EXT_THREAD_POOL,
};
use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::{clap_process, clap_process_status, CLAP_PROCESS_CONTINUE};
use clap_sys::version::CLAP_VERSION;

use stave_host::clap::ClapInstance;
use stave_host::config::HostConfig;
use stave_host::realtime::{Block, Processor, TaskPool};

// ---- the plugin ---------------------------------------------------------

/// Tasks each `process` asks for.
const TASKS: u32 = 4;

struct Fake {
    plugin: clap_plugin,
    host: *const clap_host,
    pool: *const clap_host_thread_pool,
    check: *const clap_host_thread_check,
    /// Tasks run since the last `process` read it.
    ran: AtomicU32,
}

/// Role answers that were wrong (a task or process not on an audio
/// thread, process on the main thread, init off it).
static WRONG_ROLES: AtomicU32 = AtomicU32::new(0);

unsafe fn fake<'a>(plugin: *const clap_plugin) -> &'a Fake {
    unsafe { &*((*plugin).plugin_data as *const Fake) }
}

impl Fake {
    fn is_audio(&self) -> bool {
        unsafe {
            self.check
                .as_ref()
                .and_then(|c| c.is_audio_thread)
                .is_some_and(|f| f(self.host))
        }
    }

    fn is_main(&self) -> bool {
        unsafe {
            self.check
                .as_ref()
                .and_then(|c| c.is_main_thread)
                .is_some_and(|f| f(self.host))
        }
    }

    fn wrong(&self, bad: bool) {
        if bad {
            WRONG_ROLES.fetch_add(1, Ordering::Relaxed);
        }
    }
}

struct Desc(clap_plugin_descriptor);
unsafe impl Sync for Desc {}
struct Features([*const c_char; 2]);
unsafe impl Sync for Features {}
static FEATURES: Features = Features([c"audio-effect".as_ptr(), ptr::null()]);
static DESCRIPTOR: Desc = Desc(clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"test.thread-pool".as_ptr(),
    name: c"Thread Pool Fake".as_ptr(),
    vendor: c"stave".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1".as_ptr(),
    description: c"".as_ptr(),
    features: &FEATURES.0 as *const _ as *const *const c_char,
});

unsafe extern "C" fn init(plugin: *const clap_plugin) -> bool {
    let f = unsafe { &mut *((*plugin).plugin_data as *mut Fake) };
    let host = unsafe { &*f.host };
    let get = host.get_extension.unwrap();
    f.pool = unsafe { get(f.host, CLAP_EXT_THREAD_POOL.as_ptr()) }.cast();
    f.check = unsafe { get(f.host, CLAP_EXT_THREAD_CHECK.as_ptr()) }.cast();
    f.wrong(!f.is_main() || f.is_audio());
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    drop(unsafe { Box::from_raw((*plugin).plugin_data as *mut Fake) });
}

unsafe extern "C" fn activate(_: *const clap_plugin, _: f64, _: u32, _: u32) -> bool {
    true
}
unsafe extern "C" fn nothing(_: *const clap_plugin) {}
unsafe extern "C" fn yes(_: *const clap_plugin) -> bool {
    true
}

/// Asks for `TASKS` tasks; writes how many ran (or −1 if refused) to
/// every output sample.
unsafe extern "C" fn process(
    plugin: *const clap_plugin,
    p: *const clap_process,
) -> clap_process_status {
    let f = unsafe { fake(plugin) };
    f.wrong(!f.is_audio() || f.is_main());
    let request = unsafe { f.pool.as_ref() }.and_then(|p| p.request_exec);
    let ok = request.is_some_and(|r| unsafe { r(f.host, TASKS) });
    let ran = f.ran.swap(0, Ordering::Relaxed);
    let value = if ok { ran as f32 } else { -1.0 };
    let p = unsafe { &*p };
    let out = unsafe { &*p.audio_outputs };
    let ch = unsafe { std::slice::from_raw_parts_mut(*out.data32, p.frames_count as usize) };
    ch.fill(value);
    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn exec(plugin: *const clap_plugin, _task: u32) {
    let f = unsafe { fake(plugin) };
    f.wrong(!f.is_audio());
    f.ran.fetch_add(1, Ordering::Relaxed);
}

static THREAD_POOL: clap_plugin_thread_pool = clap_plugin_thread_pool { exec: Some(exec) };

unsafe extern "C" fn port_count(_: *const clap_plugin, _: bool) -> u32 {
    1
}
unsafe extern "C" fn port_get(
    _: *const clap_plugin,
    index: u32,
    _: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    let info = unsafe { &mut *info };
    info.id = index;
    info.name = [0; 256];
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    info.channel_count = 1;
    info.port_type = CLAP_PORT_MONO.as_ptr();
    info.in_place_pair = u32::MAX;
    true
}
static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(port_count),
    get: Some(port_get),
};

unsafe extern "C" fn get_extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_THREAD_POOL {
        (&THREAD_POOL as *const clap_plugin_thread_pool).cast()
    } else if id == CLAP_EXT_AUDIO_PORTS {
        (&AUDIO_PORTS as *const clap_plugin_audio_ports).cast()
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn count(_: *const clap_plugin_factory) -> u32 {
    1
}
unsafe extern "C" fn descriptor(
    _: *const clap_plugin_factory,
    _: u32,
) -> *const clap_plugin_descriptor {
    &DESCRIPTOR.0
}
unsafe extern "C" fn create(
    _: *const clap_plugin_factory,
    host: *const clap_host,
    _: *const c_char,
) -> *const clap_plugin {
    let f = Box::into_raw(Box::new(Fake {
        plugin: clap_plugin {
            desc: &DESCRIPTOR.0,
            plugin_data: ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(nothing),
            start_processing: Some(yes),
            stop_processing: Some(nothing),
            reset: Some(nothing),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(nothing),
        },
        host,
        pool: ptr::null(),
        check: ptr::null(),
        ran: AtomicU32::new(0),
    }));
    unsafe {
        (*f).plugin.plugin_data = f.cast();
        &(*f).plugin
    }
}
static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(count),
    get_plugin_descriptor: Some(descriptor),
    create_plugin: Some(create),
};

unsafe extern "C" fn entry_init(_: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID {
        (&FACTORY as *const clap_plugin_factory).cast()
    } else {
        ptr::null()
    }
}
static ENTRY: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(get_factory),
};

// ---- the host side ------------------------------------------------------

/// `workers` scoped threads plus the caller, pulling task indices.
struct ScopedPool {
    workers: usize,
    batches: AtomicU32,
}

impl TaskPool for ScopedPool {
    fn run(&self, tasks: u32, f: &(dyn Fn(u32) + Sync)) -> bool {
        self.batches.fetch_add(1, Ordering::Relaxed);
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
            work();
        });
        true
    }
}

fn block(p: &mut dyn Processor, pool: Option<&dyn TaskPool>) -> f32 {
    let x = [0.0f32; 64];
    let mut y = [0.0f32; 64];
    let cx = Block {
        pool,
        ..Block::new(&[], &[])
    };
    p.process(&[&x], &mut [&mut y], &cx);
    y[0]
}

/// One test: the role counter is process-wide.
#[test]
fn a_plugin_runs_its_tasks_on_the_engine_pool_during_process() {
    let config = HostConfig {
        max_block: NonZeroUsize::new(64).unwrap(),
        ..HostConfig::default()
    };
    let (mut p, mut c) = ClapInstance::from_entry(&ENTRY, config)
        .expect("the fake opens")
        .split();
    assert_eq!(c.name(), "Thread Pool Fake");
    assert_eq!((p.layout().inputs, p.layout().outputs), (1, 1));
    let pool = ScopedPool {
        workers: 3,
        batches: AtomicU32::new(0),
    };
    assert_eq!(
        block(&mut p, Some(&pool)),
        TASKS as f32,
        "every task ran, and request_exec said so"
    );
    assert_eq!(block(&mut p, Some(&pool)), TASKS as f32);
    assert_eq!(pool.batches.load(Ordering::Relaxed), 2);
    assert_eq!(
        block(&mut p, None),
        -1.0,
        "no pool lent: refused, the plugin works alone"
    );
    // The processor moves to another thread (CLAP's audio role is not a
    // fixed thread) and still finds the pool.
    let moved = std::thread::spawn(move || {
        let pool = ScopedPool {
            workers: 1,
            batches: AtomicU32::new(0),
        };
        let v = block(&mut p, Some(&pool));
        (p, v)
    });
    let (p, v) = moved.join().unwrap();
    assert_eq!(v, TASKS as f32);
    c.poll();
    drop(p);
    assert_eq!(
        WRONG_ROLES.load(Ordering::Relaxed),
        0,
        "thread-check answered every role right"
    );
}
