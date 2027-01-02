//! The host's `Linux::IRunLoop`, which an X11 VST3 view asks its
//! [`PlugFrame`](super::vst3) for: the handlers it registers (its
//! display connection's descriptor, a repaint timer) become entries on
//! the UI thread's [`main_loop`], which the app services. Each entry
//! holds a reference to its handler until it is unregistered, or until
//! the editor closes and [`RunLoop::forget`] drops whatever the plugin left.
//!
//! Refcounted: the frame holds one reference, a view that asked for it
//! another.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use stave_host::main_loop::{self, Owner};
use stave_vst3_sys::{
    FUnknown, IEventHandlerVtbl, IRunLoopVtbl, ITimerHandlerVtbl, Tresult, Tuid, IID_FUNKNOWN,
    IID_IRUN_LOOP, K_INVALID_ARGUMENT, K_NO_INTERFACE, K_RESULT_OK,
};

use super::vst3::{release, vtbl, UnknownVtbl};

/// The run loop (see the module).
#[repr(C)]
pub(crate) struct RunLoop {
    vtbl: *const IRunLoopVtbl,
    refs: AtomicU32,
}

static RUN_LOOP_VTBL: IRunLoopVtbl = IRunLoopVtbl {
    query_interface,
    add_ref,
    release: run_loop_release,
    register_event_handler,
    unregister_event_handler,
    register_timer,
    unregister_timer,
};

impl RunLoop {
    /// A run loop with one reference (the caller's).
    pub fn make() -> *mut FUnknown {
        Box::into_raw(Box::new(RunLoop {
            vtbl: &RUN_LOOP_VTBL,
            refs: AtomicU32::new(1),
        }))
        .cast()
    }

    /// Drop every entry the plugin left on the loop through `this`
    /// (main thread); how many.
    pub fn forget(this: *mut FUnknown) -> usize {
        main_loop::forget(this as usize)
    }
}

/// One reference to a plugin's handler, given up when dropped.
struct Handler(*mut FUnknown);

impl Handler {
    /// # Safety
    /// `h` is a live COM object.
    unsafe fn hold(h: *mut FUnknown) -> Self {
        // SAFETY: the caller's contract; every vtable starts with FUnknown.
        unsafe { (vtbl::<UnknownVtbl>(h).add_ref)(h) };
        Handler(h)
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        // SAFETY: the reference `hold` took.
        unsafe { release(self.0) };
    }
}

unsafe extern "C" fn query_interface(
    this: *mut FUnknown,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: COM's contract: `iid` and `obj` are valid pointers.
    let (iid, obj) = unsafe { (&*iid, &mut *obj) };
    if *iid == IID_FUNKNOWN || *iid == IID_IRUN_LOOP {
        // SAFETY: a live run loop (the caller holds a reference).
        unsafe { add_ref(this) };
        *obj = this.cast();
        K_RESULT_OK
    } else {
        *obj = ptr::null_mut();
        K_NO_INTERFACE
    }
}

unsafe extern "C" fn add_ref(this: *mut FUnknown) -> u32 {
    // SAFETY: a live run loop (the caller holds a reference).
    unsafe { &*this.cast::<RunLoop>() }
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "C" fn run_loop_release(this: *mut FUnknown) -> u32 {
    // SAFETY: a live run loop; the caller gives up its reference.
    let left = unsafe { &*this.cast::<RunLoop>() }
        .refs
        .fetch_sub(1, Ordering::AcqRel)
        - 1;
    if left == 0 {
        // SAFETY: the last reference: made by `Box::into_raw` in `new`.
        drop(unsafe { Box::from_raw(this.cast::<RunLoop>()) });
    }
    left
}

unsafe extern "C" fn register_event_handler(
    this: *mut FUnknown,
    handler: *mut FUnknown,
    fd: i32,
) -> Tresult {
    if handler.is_null() || fd < 0 {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: the plugin's live handler (the call's contract).
    let h = unsafe { Handler::hold(handler) };
    let call = move |fd, _ready| {
        // The whole handler (its reference), not just its pointer.
        let h = &h;
        // SAFETY: the handler this entry holds a reference to, called on
        // the UI thread (the loop's).
        unsafe { (vtbl::<IEventHandlerVtbl>(h.0).on_fd_is_set)(h.0, fd) }
    };
    let owner = Owner::new(this as usize);
    if main_loop::add_fd(&owner, handler as usize, fd, main_loop::READ, call) {
        K_RESULT_OK
    } else {
        K_INVALID_ARGUMENT
    }
}

unsafe extern "C" fn unregister_event_handler(
    this: *mut FUnknown,
    handler: *mut FUnknown,
) -> Tresult {
    if main_loop::remove_fds(this as usize, handler as usize) > 0 {
        K_RESULT_OK
    } else {
        K_INVALID_ARGUMENT
    }
}

unsafe extern "C" fn register_timer(
    this: *mut FUnknown,
    handler: *mut FUnknown,
    milliseconds: u64,
) -> Tresult {
    if handler.is_null() || milliseconds == 0 {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: the plugin's live handler (the call's contract).
    let h = unsafe { Handler::hold(handler) };
    let call = move || {
        let h = &h;
        // SAFETY: as in `register_event_handler`.
        unsafe { (vtbl::<ITimerHandlerVtbl>(h.0).on_timer)(h.0) }
    };
    let owner = Owner::new(this as usize);
    main_loop::add_timer(
        &owner,
        handler as usize,
        Duration::from_millis(milliseconds),
        call,
    );
    K_RESULT_OK
}

unsafe extern "C" fn unregister_timer(this: *mut FUnknown, handler: *mut FUnknown) -> Tresult {
    if main_loop::remove_timers(this as usize, handler as usize) > 0 {
        K_RESULT_OK
    } else {
        K_INVALID_ARGUMENT
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Instant;

    use super::*;

    /// A plugin's handler: both interfaces on one object, counting its
    /// references and calls.
    #[repr(C)]
    struct Probe {
        vtbl: *const ITimerHandlerVtbl,
        refs: Cell<u32>,
        ticks: Cell<u32>,
    }

    unsafe extern "C" fn probe_qi(
        _: *mut FUnknown,
        _: *const Tuid,
        _: *mut *mut c_void,
    ) -> Tresult {
        K_NO_INTERFACE
    }
    unsafe extern "C" fn probe_ref(this: *mut FUnknown) -> u32 {
        // SAFETY: the test's probe.
        let p = unsafe { &*this.cast::<Probe>() };
        p.refs.set(p.refs.get() + 1);
        p.refs.get()
    }
    unsafe extern "C" fn probe_release(this: *mut FUnknown) -> u32 {
        // SAFETY: the test's probe.
        let p = unsafe { &*this.cast::<Probe>() };
        p.refs.set(p.refs.get() - 1);
        p.refs.get()
    }
    unsafe extern "C" fn probe_tick(this: *mut FUnknown) {
        // SAFETY: the test's probe.
        let p = unsafe { &*this.cast::<Probe>() };
        p.ticks.set(p.ticks.get() + 1);
    }
    static PROBE_VTBL: ITimerHandlerVtbl = ITimerHandlerVtbl {
        query_interface: probe_qi,
        add_ref: probe_ref,
        release: probe_release,
        on_timer: probe_tick,
    };

    fn rl(this: *mut FUnknown) -> &'static IRunLoopVtbl {
        // SAFETY: a live run loop.
        unsafe { vtbl(this) }
    }

    #[test]
    fn a_timer_runs_on_the_loop_and_holds_its_handler_until_unregistered() {
        let probe = Probe {
            vtbl: &PROBE_VTBL,
            refs: Cell::new(1),
            ticks: Cell::new(0),
        };
        let h = ptr::from_ref(&probe).cast_mut().cast::<FUnknown>();
        let run_loop = RunLoop::make();
        let v = rl(run_loop);
        // SAFETY: the live run loop and probe.
        unsafe {
            assert_eq!((v.register_timer)(run_loop, h, 16), K_RESULT_OK);
            assert_eq!(probe.refs.get(), 2, "the loop holds the handler");
            main_loop::service(Instant::now() + Duration::from_secs(1));
            assert_eq!(probe.ticks.get(), 1);
            assert_eq!((v.unregister_timer)(run_loop, h), K_RESULT_OK);
            assert_eq!(probe.refs.get(), 1, "given back");
            assert_eq!((v.unregister_timer)(run_loop, h), K_INVALID_ARGUMENT);
            assert_eq!(
                (v.register_timer)(run_loop, ptr::null_mut(), 16),
                K_INVALID_ARGUMENT
            );
            run_loop_release(run_loop);
        }
    }

    #[test]
    fn forget_gives_back_what_a_plugin_left_registered() {
        let probe = Probe {
            vtbl: &PROBE_VTBL,
            refs: Cell::new(1),
            ticks: Cell::new(0),
        };
        let h = ptr::from_ref(&probe).cast_mut().cast::<FUnknown>();
        let run_loop = RunLoop::make();
        let v = rl(run_loop);
        let mut fds = [0; 2];
        // SAFETY: the live run loop and probe; a valid out-array.
        unsafe {
            assert_eq!(libc_pipe(&mut fds), 0);
            assert_eq!((v.register_timer)(run_loop, h, 16), K_RESULT_OK);
            assert_eq!((v.register_event_handler)(run_loop, h, fds[0]), K_RESULT_OK);
            assert_eq!(probe.refs.get(), 3);
            assert_eq!(RunLoop::forget(run_loop), 2);
            assert_eq!(probe.refs.get(), 1, "both references given back");
            run_loop_release(run_loop);
            close(fds[0]);
            close(fds[1]);
        }
    }

    extern "C" {
        #[link_name = "pipe"]
        fn libc_pipe(fds: &mut [i32; 2]) -> i32;
        fn close(fd: i32) -> i32;
    }
}
