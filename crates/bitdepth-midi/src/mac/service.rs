//! The process's CoreMIDI thread: a CFRunLoop that runs forever, where
//! every client this crate creates is created, notified and disposed.
//!
//! CoreMIDI delivers every client's notifications on the run loop that
//! was current when the process *first* called `MIDIClientCreate`. If
//! that thread later exits (or never runs its loop), hot-plug silently
//! stops for every later client — observed on macOS 14 when an `Input`
//! was dropped and reopened. So the first thing this thread does is
//! create a primer client, and it never exits.

use std::ffi::c_void;
use std::sync::{mpsc, OnceLock};

use super::cf_string::CfString;
use super::check;
use super::ffi::cf::*;
use super::ffi::midi::MIDIClientCreate;

type Job = Box<dyn FnOnce() + Send>;

/// The running service thread.
pub(super) struct Service {
    rl: CFRunLoopRef,
}

// SAFETY: `rl` is only passed to `CFRunLoopAddTimer` and
// `CFRunLoopWakeUp`, both thread-safe; the run loop lives forever.
unsafe impl Send for Service {}
// SAFETY: as above; `&Service` exposes nothing else.
unsafe impl Sync for Service {}

/// Starts the service on first use.
pub(super) fn service() -> Result<&'static Service, String> {
    static SERVICE: OnceLock<Result<Service, String>> = OnceLock::new();
    SERVICE.get_or_init(start).as_ref().map_err(Clone::clone)
}

fn start() -> Result<Service, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("bitdepth-midi".into())
        .spawn(move || serve(tx))
        .map_err(|e| format!("spawning the MIDI thread: {e}"))?;
    rx.recv()
        .map_err(|_| "the MIDI thread exited during setup".to_string())?
}

/// The thread body: primer client, report, run the loop forever.
fn serve(ready: mpsc::Sender<Result<Service, String>>) {
    let mut primer = 0;
    let name = CfString::new("Bitdepth");
    // SAFETY: no notify proc; `primer` is a valid out-pointer. The
    // client is never disposed: it pins notifications to this thread.
    let status =
        unsafe { MIDIClientCreate(name.as_ptr(), None, std::ptr::null_mut(), &mut primer) };
    if let Err(e) = check(status, "MIDIClientCreate") {
        let _ = ready.send(Err(e));
        return;
    }
    // A loop with no sources returns at once; a far-off repeating timer
    // keeps it waiting for jobs and notifications instead.
    // SAFETY: a valid callback and no context.
    let keepalive = unsafe {
        CFRunLoopTimerCreate(
            std::ptr::null(),
            CFAbsoluteTimeGetCurrent() + 1e9,
            1e9,
            0,
            0,
            noop,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: no preconditions.
    let rl = unsafe { CFRunLoopGetCurrent() };
    // SAFETY: `keepalive` is a live timer; the mode is the CF constant.
    unsafe { CFRunLoopAddTimer(rl, keepalive, kCFRunLoopDefaultMode) };
    let _ = ready.send(Ok(Service { rl }));
    loop {
        // SAFETY: running the current thread's loop has no preconditions.
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1e9, 0) };
    }
}

impl Service {
    /// Runs `f` on the service thread and returns its result. Must not be
    /// called from the service thread itself.
    pub(super) fn call<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> R {
        let (tx, rx) = mpsc::sync_channel(1);
        let job: Job = Box::new(move || {
            let _ = tx.send(f());
        });
        let mut ctx = CFRunLoopTimerContext {
            version: 0,
            info: Box::into_raw(Box::new(job)) as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copyDescription: std::ptr::null(),
        };
        // A one-shot timer due now: the run loop fires it once, on its
        // thread, then invalidates it.
        // SAFETY: `ctx` is read during the call; `info` is consumed by
        // `run_job` exactly once, when the timer fires.
        let timer = unsafe {
            CFRunLoopTimerCreate(
                std::ptr::null(),
                CFAbsoluteTimeGetCurrent(),
                0.0,
                0,
                0,
                run_job,
                &mut ctx,
            )
        };
        assert!(!timer.is_null(), "CFRunLoopTimerCreate");
        // SAFETY: thread-safe calls on a live run loop; the loop retains
        // the timer, so our Create reference is released at once.
        unsafe {
            CFRunLoopAddTimer(self.rl, timer, kCFRunLoopDefaultMode);
            CFRelease(timer);
            CFRunLoopWakeUp(self.rl);
        }
        rx.recv().expect("MIDI service job panicked")
    }
}

extern "C" fn run_job(_timer: CFRunLoopTimerRef, info: *mut c_void) {
    // SAFETY: `info` is the `Box<Job>` leaked in `call`; a one-shot timer
    // fires once, so it is reclaimed once.
    let job = unsafe { Box::from_raw(info as *mut Job) };
    job();
}

extern "C" fn noop(_timer: CFRunLoopTimerRef, _info: *mut c_void) {}
