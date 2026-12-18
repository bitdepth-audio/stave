//! The few AppKit calls an embed makes, typed: `objc_msgSend` cast to
//! each message's exact signature, and [`View`], one owned NSView.

use std::ffi::{c_void, CStr};
use std::mem::transmute;
use std::ptr;

use crate::geometry::Rect;

pub(crate) type Id = *mut c_void;
type Sel = *const c_void;

/// Objective-C's `BOOL`: `bool` on arm64, `signed char` on x86_64.
#[cfg(target_arch = "aarch64")]
type ObjcBool = bool;
#[cfg(not(target_arch = "aarch64"))]
type ObjcBool = i8;

#[cfg(target_arch = "aarch64")]
fn objc_bool(b: bool) -> ObjcBool {
    b
}
#[cfg(not(target_arch = "aarch64"))]
fn objc_bool(b: bool) -> ObjcBool {
    i8::from(b)
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

extern "C" {
    fn objc_msgSend();
    fn sel_registerName(name: *const std::ffi::c_char) -> Sel;
    fn objc_getClass(name: *const std::ffi::c_char) -> Id;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    w: f64,
    h: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

impl From<Rect> for CGRect {
    fn from(r: Rect) -> Self {
        CGRect {
            origin: CGPoint { x: r.x, y: r.y },
            size: CGSize { w: r.w, h: r.h },
        }
    }
}

impl From<CGRect> for Rect {
    fn from(r: CGRect) -> Self {
        Rect::new(r.origin.x, r.origin.y, r.size.w, r.size.h)
    }
}

fn sel(name: &CStr) -> Sel {
    // SAFETY: registering a selector name is thread-safe and idempotent;
    // `name` is nul-terminated.
    unsafe { sel_registerName(name.as_ptr()) }
}

/// The dispatcher for a message returning a struct in registers or
/// none: `objc_msgSend` everywhere.
fn dispatch() -> *const () {
    objc_msgSend as *const ()
}

/// The dispatcher for a message returning a `CGRect`: on x86_64 a
/// 32-byte struct comes back in memory, through `objc_msgSend_stret`;
/// arm64 has no `_stret` variant.
fn dispatch_rect() -> *const () {
    #[cfg(target_arch = "x86_64")]
    {
        extern "C" {
            fn objc_msgSend_stret();
        }
        objc_msgSend_stret as *const ()
    }
    #[cfg(not(target_arch = "x86_64"))]
    dispatch()
}

/// One message signature per function: `$name(receiver, selector,
/// args…) -> ret`, sent through `$dispatch`.
macro_rules! messages {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $dispatch:ident;)*) => {$(
        /// # Safety
        /// `obj` is a live object (or a class) that answers the selector
        /// with exactly this signature; called on the main thread.
        unsafe fn $name(obj: Id, s: Sel $(, $arg: $ty)*) -> $ret {
            // SAFETY: the dispatcher forwards these arguments and this
            // return exactly as a C function of this signature takes
            // them (`dispatch_rect` picks the struct-return variant
            // where the ABI needs one), so the cast is the message's
            // real signature.
            let f = unsafe {
                transmute::<*const (), unsafe extern "C" fn(Id, Sel $(, $ty)*) -> $ret>($dispatch())
            };
            // SAFETY: the caller's contract.
            unsafe { f(obj, s $(, $arg)*) }
        }
    )*};
}

messages! {
    send_id() -> Id = dispatch;
    send_bool() -> ObjcBool = dispatch;
    send_u64() -> u64 = dispatch;
    send_void() -> () = dispatch;
    send_void_id(a: Id) -> () = dispatch;
    send_void_bool(a: ObjcBool) -> () = dispatch;
    send_id_rect(a: CGRect) -> Id = dispatch;
    send_void_rect(a: CGRect) -> () = dispatch;
    send_void_size(a: CGSize) -> () = dispatch;
    send_rect() -> CGRect = dispatch_rect;
    send_rect_rect_id(a: CGRect, b: Id) -> CGRect = dispatch_rect;
    send_rect_rect(a: CGRect) -> CGRect = dispatch_rect;
    send_id_u64(a: u64) -> Id = dispatch;
}

/// Whether the window `view` is in can be seen: it has one, and AppKit
/// says some of it is visible (not minimized, covered, on another Space,
/// or hidden with the app).
///
/// # Safety
/// `view` is a live NSView; main thread.
pub(crate) unsafe fn window_of_view_visible(view: Id) -> bool {
    /// `NSWindowOcclusionStateVisible`.
    const VISIBLE: u64 = 1 << 1;
    // SAFETY: the caller's contract; `-window` is nil or a live NSWindow.
    unsafe {
        let window = send_id(view, sel(c"window"));
        !window.is_null() && send_u64(window, sel(c"occlusionState")) & VISIBLE != 0
    }
}

/// One owned (+1) reference to an NSView this crate made. Dropping it
/// removes the view from its superview and releases it.
///
/// Main-thread only: it is made on the main thread (`new`'s contract)
/// and is not `Send` (the raw pointer), so every call stays there.
pub(crate) struct View(Id);

impl View {
    /// A hidden, empty NSView `w` × `h` points.
    ///
    /// # Safety
    /// Main thread only.
    pub unsafe fn new(w: f64, h: f64) -> Self {
        // SAFETY: `+[NSView alloc]` then `-initWithFrame:`, the
        // designated initializer; the main thread (the caller's
        // contract). The result is the +1 reference `View` owns.
        let view = unsafe {
            let raw = send_id(objc_getClass(c"NSView".as_ptr()), sel(c"alloc"));
            send_id_rect(
                raw,
                sel(c"initWithFrame:"),
                Rect::new(0.0, 0.0, w, h).into(),
            )
        };
        let view = View(view);
        view.set_hidden(true);
        view
    }

    pub fn as_ptr(&self) -> Id {
        self.0
    }

    /// Add this view as a subview of `parent` (which retains it).
    ///
    /// # Safety
    /// `parent` is a live NSView.
    pub unsafe fn add_to(&self, parent: Id) {
        // SAFETY: `-addSubview:` on the caller's live view.
        unsafe { send_void_id(parent, sel(c"addSubview:"), self.0) }
    }

    /// Take this view out of its superview (and so out of the window);
    /// this `View` keeps its own reference.
    pub fn remove_from_superview(&self) {
        // SAFETY: `View`'s invariant.
        unsafe { send_void(self.0, sel(c"removeFromSuperview")) }
    }

    /// This view's subviews, at most `limit` of them, depth first (it
    /// not included).
    pub fn descendants(&self, limit: usize) -> Vec<Id> {
        let mut out = Vec::new();
        let mut stack = vec![(self.0, 0usize)];
        while let Some((v, depth)) = stack.pop() {
            if depth >= 8 {
                continue;
            }
            // SAFETY: `v` is this live view or one of its live subviews;
            // `-subviews` returns a live NSArray of live views.
            unsafe {
                let subs = send_id(v, sel(c"subviews"));
                if subs.is_null() {
                    continue;
                }
                let n = send_u64(subs, sel(c"count"));
                for i in 0..n {
                    let child = send_id_u64(subs, sel(c"objectAtIndex:"), i);
                    if child.is_null() {
                        continue;
                    }
                    if out.len() >= limit {
                        return out;
                    }
                    out.push(child);
                    stack.push((child, depth + 1));
                }
            }
        }
        out
    }

    /// Clip subviews to this view's bounds: layer-backed with
    /// `masksToBounds` (AppKit stopped clipping subviews by default in
    /// the macOS 14 SDK).
    pub fn clip_to_bounds(&self) {
        // SAFETY: `View`'s invariant (a live NSView, main thread);
        // `-setWantsLayer:YES` makes `-layer` a live CALayer.
        unsafe {
            send_void_bool(self.0, sel(c"setWantsLayer:"), objc_bool(true));
            let layer = send_id(self.0, sel(c"layer"));
            if !layer.is_null() {
                send_void_bool(layer, sel(c"setMasksToBounds:"), objc_bool(true));
            }
        }
    }

    /// Whether AppKit resizes the subviews when this view's frame
    /// changes. Off for a plugin's container: the plugin sizes its own
    /// view (VST3 `onSize`, CLAP `set_size`), and AppKit stretching it
    /// as well leaves it the wrong size and off its origin.
    pub fn set_autoresizes_subviews(&self, on: bool) {
        // SAFETY: `View`'s invariant.
        unsafe { send_void_bool(self.0, sel(c"setAutoresizesSubviews:"), objc_bool(on)) }
    }

    pub fn set_hidden(&self, hidden: bool) {
        // SAFETY: `View`'s invariant.
        unsafe { send_void_bool(self.0, sel(c"setHidden:"), objc_bool(hidden)) }
    }

    /// The frame in the superview's coordinates (AppKit's: y up).
    pub fn set_frame(&self, frame: Rect) {
        // SAFETY: `View`'s invariant.
        unsafe { send_void_rect(self.0, sel(c"setFrame:"), frame.into()) }
    }

    /// The frame's size, keeping its origin.
    pub fn set_frame_size(&self, (w, h): (f64, f64)) {
        // SAFETY: `View`'s invariant.
        unsafe { send_void_size(self.0, sel(c"setFrameSize:"), CGSize { w, h }) }
    }

    /// The bounds size: what the subviews are laid out in. A frame
    /// smaller than the bounds scales the drawing and the mouse together.
    pub fn set_bounds_size(&self, (w, h): (f64, f64)) {
        // SAFETY: `View`'s invariant.
        unsafe { send_void_size(self.0, sel(c"setBoundsSize:"), CGSize { w, h }) }
    }

    /// The first subview's frame in this view's coordinates (AppKit's:
    /// y up), and whether this view is flipped: where the plugin put its
    /// own view inside the container. `None` with no subview.
    pub fn child_frame(&self) -> Option<(Rect, bool)> {
        // SAFETY: `View`'s invariant; `-subviews` is a live NSArray,
        // `-firstObject` a live NSView or nil (checked).
        unsafe {
            let subs = send_id(self.0, sel(c"subviews"));
            let first = send_id(subs, sel(c"firstObject"));
            if first.is_null() {
                return None;
            }
            let flipped = send_bool(self.0, sel(c"isFlipped"));
            Some((
                Rect::from(send_rect(first, sel(c"frame"))),
                flipped != objc_bool(false),
            ))
        }
    }

    /// The view on screen, in global points from the primary display's
    /// top-left (what `screencapture -R` takes); `None` outside a window.
    pub fn screen_rect(&self) -> Option<Rect> {
        // SAFETY: `View`'s invariant; `-window`, `+[NSScreen screens]`
        // and `-firstObject` return live objects or nil, checked.
        unsafe {
            let window = send_id(self.0, sel(c"window"));
            if window.is_null() {
                return None;
            }
            let bounds = send_rect(self.0, sel(c"bounds"));
            let in_window =
                send_rect_rect_id(self.0, sel(c"convertRect:toView:"), bounds, ptr::null_mut());
            let on_screen = send_rect_rect(window, sel(c"convertRectToScreen:"), in_window);
            let screens = send_id(objc_getClass(c"NSScreen".as_ptr()), sel(c"screens"));
            let primary = send_id(screens, sel(c"firstObject"));
            if primary.is_null() {
                return None;
            }
            let display = send_rect(primary, sel(c"frame"));
            let r = Rect::from(on_screen);
            Some(Rect::new(r.x, display.size.h - r.bottom(), r.w, r.h))
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: `View`'s invariant; this drops the +1 reference it owns.
        unsafe {
            send_void(self.0, sel(c"removeFromSuperview"));
            send_void(self.0, sel(c"release"));
        }
    }
}
