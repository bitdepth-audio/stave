//! Display-synchronized frame pacing and visibility/occlusion gating for
//! [`FaceView`](crate::FaceView).
//!
//! * On macOS 14+, uses AppKit's main-thread `CADisplayLink`
//!   (`-[NSView displayLinkWithTarget:selector:]`), which tracks the
//!   refresh rate of whichever display the host window sits on (60 Hz,
//!   120 Hz ProMotion, external monitors).
//! * On macOS 11–13, falls back to `CVDisplayLink` signalling a coalesced
//!   `CFRunLoopSource0` on the main run loop (`kCFRunLoopCommonModes`).
//! * Pauses completely (`0` wakeups/s) whenever the view has no window,
//!   is hidden (or has a hidden ancestor), has an empty `visibleRect`
//!   (scrolled out of a clipping dock), or belongs to an occluded
//!   `NSWindow` (`NSWindowOcclusionStateVisible == 0`).

use core::cell::Cell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Arc;

use crate::cf::{CGRect, CfRef};
use crate::objc::{class, sel, send, MainThread, Obj, Retained};
use crate::view::AttachError;

/// `NSWindowOcclusionStateVisible` (`1 << 1`).
const WINDOW_OCCLUSION_VISIBLE: u64 = 1 << 1;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopSourceCreate(
        allocator: *const c_void,
        order: isize,
        context: *mut SourceContext,
    ) -> *mut c_void;
    fn CFRunLoopSourceSignal(source: *mut c_void);
    fn CFRunLoopSourceInvalidate(source: *mut c_void);
    fn CFRunLoopWakeUp(rl: *mut c_void);
    static kCFRunLoopCommonModes: *const c_void;
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSWindowDidChangeOcclusionStateNotification: *mut c_void;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVDisplayLinkCreateWithActiveCGDisplays(link_out: *mut *mut c_void) -> i32;
    fn CVDisplayLinkSetOutputCallback(
        link: *mut c_void,
        callback: unsafe extern "C" fn(
            link: *mut c_void,
            now: *const c_void,
            output_time: *const c_void,
            flags_in: u64,
            flags_out: *mut u64,
            user_info: *mut c_void,
        ) -> i32,
        user_info: *mut c_void,
    ) -> i32;
    fn CVDisplayLinkStart(link: *mut c_void) -> i32;
    fn CVDisplayLinkStop(link: *mut c_void) -> i32;
    fn CVDisplayLinkRelease(link: *mut c_void);
}

/// `CFRunLoopSourceContext` (version 0).
#[repr(C)]
struct SourceContext {
    version: isize,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> *const c_void>,
    equal: Option<extern "C" fn(*const c_void, *const c_void) -> u8>,
    hash: Option<extern "C" fn(*const c_void) -> usize>,
    schedule: Option<extern "C" fn(*mut c_void, *mut c_void, *const c_void)>,
    cancel: Option<extern "C" fn(*mut c_void, *mut c_void, *const c_void)>,
    perform: extern "C" fn(*mut c_void),
}

/// Thread-safe relay from CoreVideo's display thread to the main thread's
/// coalesced `CFRunLoopSource0`.
struct CvRelay {
    source: AtomicPtr<c_void>,
    run_loop: AtomicPtr<c_void>,
}

enum Backend {
    /// macOS 14+ AppKit `CADisplayLink` attached to `NSRunLoopCommonModes`.
    CaDisplayLink(Retained),
    /// macOS 11–13 `CVDisplayLink` + coalesced `CFRunLoopSource0`.
    CvDisplayLink {
        link: *mut c_void,
        source: CfRef,
        relay: Arc<CvRelay>,
    },
}

/// Display-synchronized frame pacer for one mounted `StaveFaceView`.
/// Lives on the main thread (inside `Mount`).
pub(crate) struct Pacer {
    backend: Backend,
    paused: Cell<bool>,
    observed_window: Cell<Option<Obj>>,
}

impl Pacer {
    /// Create and attach a display-synchronized pacer for `view`.
    ///
    /// # Safety
    /// `view` is a live `StaveFaceView` instance on the main thread, and
    /// `on_source` calls the view's main-thread vsync handler.
    pub(crate) unsafe fn new(
        _main: MainThread,
        view: Obj,
        on_source: extern "C" fn(*mut c_void),
    ) -> Result<Self, AttachError> {
        // SAFETY: NSObject `respondsToSelector:` on the live `NSView`.
        let has_ca: bool = unsafe {
            send(
                view,
                sel!(c"respondsToSelector:"),
                (sel!(c"displayLinkWithTarget:selector:"),),
            )
        };
        let backend = if has_ca {
            // SAFETY: `view` responds to `displayLinkWithTarget:selector:`
            // and implements `staveVsync:`.
            unsafe { Self::new_ca_link(view)? }
        } else {
            // SAFETY: `view` lives until `stop` invalidates `source` and
            // stops `CVDisplayLink`.
            unsafe { Self::new_cv_link(view, on_source)? }
        };
        Ok(Pacer {
            backend,
            paused: Cell::new(true),
            observed_window: Cell::new(None),
        })
    }

    /// # Safety
    /// `view` responds to `displayLinkWithTarget:selector:` on main thread.
    unsafe fn new_ca_link(view: Obj) -> Result<Backend, AttachError> {
        // SAFETY: `displayLinkWithTarget:selector:` returns an autoreleased
        // `CADisplayLink` on macOS 14+; we retain it (+1), start it paused,
        // and add it to the main run loop in `kCFRunLoopCommonModes`.
        unsafe {
            let raw_link: Option<Obj> = send(
                view,
                sel!(c"displayLinkWithTarget:selector:"),
                (view, sel!(c"staveVsync:")),
            );
            let raw_link = raw_link.ok_or(AttachError::Refused("the CADisplayLink"))?;
            let retained: Option<Obj> = send(raw_link, sel!(c"retain"), ());
            let link =
                Retained::from_owned(retained.ok_or(AttachError::Refused("CADisplayLink retain"))?);
            send::<_, ()>(link.get(), sel!(c"setPaused:"), (true,));
            let run_loop: Option<Obj> = send(class(c"NSRunLoop"), sel!(c"mainRunLoop"), ());
            let run_loop = run_loop.ok_or(AttachError::Refused("NSRunLoop.mainRunLoop"))?;
            let mode = Obj::from_ptr(kCFRunLoopCommonModes.cast_mut())
                .ok_or(AttachError::Refused("kCFRunLoopCommonModes"))?;
            send::<_, ()>(link.get(), sel!(c"addToRunLoop:forMode:"), (run_loop, mode));
            Ok(Backend::CaDisplayLink(link))
        }
    }

    /// # Safety
    /// `view` is live on the main thread until `stop` runs.
    unsafe fn new_cv_link(
        view: Obj,
        on_source: extern "C" fn(*mut c_void),
    ) -> Result<Backend, AttachError> {
        let mut ctx = SourceContext {
            version: 0,
            info: view.as_ptr(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: on_source,
        };
        // SAFETY: main-thread run loop and a version-0 `CFRunLoopSourceContext`
        // copied by `CFRunLoopSourceCreate`.
        let (rl, source) = unsafe {
            let rl = CFRunLoopGetCurrent();
            let source = CfRef::from_create(CFRunLoopSourceCreate(core::ptr::null(), 0, &mut ctx))
                .ok_or(AttachError::Refused("the vsync run-loop source"))?;
            (rl, source)
        };
        let mut link: *mut c_void = core::ptr::null_mut();
        // SAFETY: `link` out-parameter initialized by CoreVideo.
        if unsafe { CVDisplayLinkCreateWithActiveCGDisplays(&mut link) } != 0 || link.is_null() {
            return Err(AttachError::Refused("the CVDisplayLink"));
        }
        let relay = Arc::new(CvRelay {
            source: AtomicPtr::new(source.as_ptr()),
            run_loop: AtomicPtr::new(rl),
        });
        // SAFETY: `link` is valid and `relay` outlives the display link
        // (`stop` stops and releases `link` before dropping `relay`).
        let status = unsafe {
            CVDisplayLinkSetOutputCallback(
                link,
                cv_vsync_callback,
                Arc::as_ptr(&relay).cast_mut().cast(),
            )
        };
        if status != 0 {
            // SAFETY: releasing the unstarted display link on error.
            unsafe { CVDisplayLinkRelease(link) };
            return Err(AttachError::Refused("CVDisplayLink callback"));
        }
        // SAFETY: adding our valid `CFRunLoopSource0` to the main run loop.
        unsafe { CFRunLoopAddSource(rl, source.as_ptr(), kCFRunLoopCommonModes) };
        Ok(Backend::CvDisplayLink {
            link,
            source,
            relay,
        })
    }

    pub(crate) fn set_paused(&self, pause: bool) {
        if self.paused.get() == pause {
            return;
        }
        self.paused.set(pause);
        match &self.backend {
            Backend::CaDisplayLink(link) => {
                // SAFETY: `link` is our live CADisplayLink on the main thread.
                unsafe { send::<_, ()>(link.get(), sel!(c"setPaused:"), (pause,)) };
            }
            Backend::CvDisplayLink { link, .. } => {
                // SAFETY: `link` is our live CVDisplayLink.
                unsafe {
                    if pause {
                        CVDisplayLinkStop(*link);
                    } else {
                        CVDisplayLinkStart(*link);
                    }
                }
            }
        }
    }

    /// Update `NSWindowDidChangeOcclusionStateNotification` registration
    /// and pause/resume the display link to match `view`'s visibility.
    ///
    /// # Safety
    /// `view` is a live `StaveFaceView` on the main thread.
    pub(crate) unsafe fn sync_visibility(&self, view: Obj) -> bool {
        // SAFETY: `view` is a live `NSView` on the main thread.
        let visible = unsafe {
            let window: Option<Obj> = send(view, sel!(c"window"), ());
            self.observe_window(view, window);
            is_view_effectively_visible(view, window)
        };
        self.set_paused(!visible);
        visible
    }

    /// Wake the display link when `view` is effectively visible (called on
    /// user input or when scrolling exposes a previously empty `visibleRect`).
    ///
    /// # Safety
    /// `view` is a live `StaveFaceView` on the main thread.
    pub(crate) unsafe fn wake_if_visible(&self, view: Obj) {
        if self.paused.get() {
            // SAFETY: `view` is a live `NSView` on the main thread.
            let visible = unsafe {
                let window: Option<Obj> = send(view, sel!(c"window"), ());
                is_view_effectively_visible(view, window)
            };
            if visible {
                self.set_paused(false);
            }
        }
    }

    /// Register/unregister `view` for `NSWindowDidChangeOcclusionStateNotification`
    /// on `next`.
    ///
    /// # Safety
    /// `view` is live on the main thread; `next` is `None` or a live `NSWindow`.
    unsafe fn observe_window(&self, view: Obj, next: Option<Obj>) {
        let prev = self.observed_window.get();
        if prev == next {
            return;
        }
        self.observed_window.set(next);
        // SAFETY: `NSNotificationCenter.defaultCenter` and AppKit's static
        // `NSWindowDidChangeOcclusionStateNotification` string, on main thread.
        unsafe {
            let Some(center) =
                send::<_, Option<Obj>>(class(c"NSNotificationCenter"), sel!(c"defaultCenter"), ())
            else {
                return;
            };
            let notif = Obj::from_ptr(NSWindowDidChangeOcclusionStateNotification);
            if notif.is_none() {
                return;
            }
            if let Some(old) = prev {
                send::<_, ()>(
                    center,
                    sel!(c"removeObserver:name:object:"),
                    (view, notif, Some(old)),
                );
            }
            if let Some(win) = next {
                send::<_, ()>(
                    center,
                    sel!(c"addObserver:selector:name:object:"),
                    (
                        view,
                        sel!(c"staveWindowOcclusionChanged:"),
                        notif,
                        Some(win),
                    ),
                );
            }
        }
    }

    /// Permanently stop the display link and unregister all notifications
    /// before `view` is removed and released.
    ///
    /// # Safety
    /// `view` is the live `StaveFaceView` `new` was called with, on the
    /// main thread.
    pub(crate) unsafe fn stop(self, view: Obj) {
        // SAFETY: unregistering `view` from `NSNotificationCenter` on main thread.
        unsafe { self.observe_window(view, None) };
        self.paused.set(true);
        match self.backend {
            Backend::CaDisplayLink(link) => {
                // SAFETY: `invalidate` removes `link` from all run loops and
                // releases its strong reference to `target` (`view`).
                unsafe { send::<_, ()>(link.get(), sel!(c"invalidate"), ()) };
                drop(link);
            }
            Backend::CvDisplayLink {
                link,
                source,
                relay,
            } => {
                relay.source.store(core::ptr::null_mut(), Ordering::SeqCst);
                relay
                    .run_loop
                    .store(core::ptr::null_mut(), Ordering::SeqCst);
                // SAFETY: stopping and releasing our `CVDisplayLink` and
                // invalidating the main-runloop `CFRunLoopSource0` before
                // dropping `source` and `relay`.
                unsafe {
                    CVDisplayLinkStop(link);
                    CFRunLoopSourceInvalidate(source.as_ptr());
                    CVDisplayLinkRelease(link);
                }
                drop(source);
                drop(relay);
            }
        }
    }
}

/// True iff `view` is attached to an on-screen, unoccluded `NSWindow`,
/// neither it nor any ancestor is hidden, and its clipped `visibleRect`
/// has positive area.
///
/// # Safety
/// `view` is a live `NSView` on the main thread; `window` is `[view window]`.
pub(crate) unsafe fn is_view_effectively_visible(view: Obj, window: Option<Obj>) -> bool {
    let Some(window) = window else {
        return false;
    };
    // SAFETY: `view` and `window` are live AppKit objects on the main thread.
    unsafe {
        let hidden: bool = send(view, sel!(c"isHiddenOrHasHiddenAncestor"), ());
        if hidden {
            return false;
        }
        let occ: u64 = send(window, sel!(c"occlusionState"), ());
        if occ & WINDOW_OCCLUSION_VISIBLE == 0 {
            return false;
        }
        let vis: CGRect = send(view, sel!(c"visibleRect"), ());
        vis.size.width > 0.0 && vis.size.height > 0.0
    }
}

unsafe extern "C" fn cv_vsync_callback(
    _link: *mut c_void,
    _now: *const c_void,
    _output_time: *const c_void,
    _flags_in: u64,
    _flags_out: *mut u64,
    user_info: *mut c_void,
) -> i32 {
    if user_info.is_null() {
        return 0;
    }
    // SAFETY: `user_info` points to `Arc<CvRelay>`, kept alive until
    // after `CVDisplayLinkStop` + `CVDisplayLinkRelease` return in `stop`.
    let relay = unsafe { &*user_info.cast_const().cast::<CvRelay>() };
    let source = relay.source.load(Ordering::Acquire);
    let rl = relay.run_loop.load(Ordering::Acquire);
    if !source.is_null() && !rl.is_null() {
        // SAFETY: `source` and `rl` remain valid until `stop` clears the
        // atomics and invalidates `source`.
        unsafe {
            CFRunLoopSourceSignal(source);
            CFRunLoopWakeUp(rl);
        }
    }
    0
}
