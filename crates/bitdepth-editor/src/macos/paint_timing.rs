//! Timing a hosted editor's paints on the main thread (macOS).
//!
//! AppKit draws a plugin's views inside its own commit (`drawRect:` on
//! each), not inside any call the host makes, so the host cannot time
//! them by wrapping its calls. Instead the `drawRect:` of each class
//! found under an editor's container is wrapped once (the class's own
//! method, never `NSView`'s: an override where a class had none would
//! change how AppKit backs it): the wrapper times the original, walks up
//! to the editor's container, and adds the time to that editor's
//! [`EditorTiming`]. A paint nested in another (a view drawing a child
//! by hand) counts once, in the outermost.
//!
//! Views drawn by Metal or by a layer's own `display` are not seen: for
//! those the figure is a floor.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use super::appkit::Id;
use crate::EditorTiming;

type Sel = *const c_void;
type Method = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect([f64; 4]);

type DrawRect = unsafe extern "C" fn(Id, Sel, CGRect);

extern "C" {
    fn sel_registerName(name: *const c_char) -> Sel;
    fn object_getClass(obj: Id) -> Id;
    fn class_getSuperclass(cls: Id) -> Id;
    fn objc_getClass(name: *const c_char) -> Id;
    fn class_copyMethodList(cls: Id, count: *mut u32) -> *mut Method;
    fn method_getName(m: Method) -> Sel;
    fn method_setImplementation(m: Method, imp: *const c_void) -> *const c_void;
    fn free(p: *mut c_void);
    fn objc_msgSend();
}

fn draw_rect_sel() -> Sel {
    // SAFETY: registering a selector is thread-safe and idempotent.
    unsafe { sel_registerName(c"drawRect:".as_ptr()) }
}

/// What the wrappers need: each wrapped class's original `drawRect:`,
/// and each editor's container with its timing.
#[derive(Default)]
struct Registry {
    /// Wrapped class (as an address) → its original implementation.
    originals: HashMap<usize, usize>,
    /// Container view (as an address) → the editor's timing.
    hosts: Vec<(usize, Arc<EditorTiming>)>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(Mutex::default)
}

fn with<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    f(&mut registry().lock().unwrap_or_else(|e| e.into_inner()))
}

/// Time the paints under `host` into `timing`.
pub(crate) fn register_host(host: Id, timing: &Arc<EditorTiming>) {
    with(|r| {
        r.hosts.retain(|(h, _)| *h != host as usize);
        r.hosts.push((host as usize, timing.clone()));
    });
}

/// `host` is going away: stop attributing to it.
pub(crate) fn unregister_host(host: Id) {
    with(|r| r.hosts.retain(|(h, _)| *h != host as usize));
}

/// Whether `cls` itself (not a superclass) implements `sel`; its method
/// if so.
///
/// # Safety
/// `cls` is a registered class.
unsafe fn own_method(cls: Id, sel: Sel) -> Option<Method> {
    let mut n = 0u32;
    // SAFETY: the caller's contract; the list is ours to free.
    unsafe {
        let list = class_copyMethodList(cls, &mut n);
        if list.is_null() {
            return None;
        }
        let found = (0..n as usize)
            .map(|i| *list.add(i))
            .find(|m| method_getName(*m) == sel);
        free(list.cast());
        found
    }
}

/// Wrap the `drawRect:` of `view`'s class (or of the nearest superclass
/// below `NSView` that defines one), once per class.
///
/// # Safety
/// `view` is a live NSView; main thread.
pub(crate) unsafe fn wrap_view(view: Id) {
    let sel = draw_rect_sel();
    // SAFETY: the caller's contract; class lookups are thread-safe.
    unsafe {
        let nsview = objc_getClass(c"NSView".as_ptr());
        let mut cls = object_getClass(view);
        while !cls.is_null() && cls != nsview {
            if let Some(m) = own_method(cls, sel) {
                with(|r| {
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        r.originals.entry(cls as usize)
                    {
                        let original =
                            method_setImplementation(m, timed_draw_rect as *const c_void);
                        e.insert(original as usize);
                    }
                });
                return;
            }
            cls = class_getSuperclass(cls);
        }
    }
}

thread_local! {
    /// Paints under way on this thread (the outermost is timed).
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// The original `drawRect:` for a view of class `cls`: the nearest
/// wrapped class at or above it.
fn original_for(mut cls: Id) -> Option<DrawRect> {
    with(|r| {
        while !cls.is_null() {
            if let Some(&imp) = r.originals.get(&(cls as usize)) {
                // SAFETY: stored from `method_setImplementation` of a
                // `drawRect:` method, whose type this is.
                return Some(unsafe { std::mem::transmute::<usize, DrawRect>(imp) });
            }
            // SAFETY: a registered class.
            cls = unsafe { class_getSuperclass(cls) };
        }
        None
    })
}

/// The timing of the editor container `view` sits in, if any.
///
/// # Safety
/// `view` is a live NSView; main thread.
unsafe fn timing_above(view: Id) -> Option<Arc<EditorTiming>> {
    // SAFETY: `-superview` is nil or a live NSView.
    let superview: unsafe extern "C" fn(Id, Sel) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    // SAFETY: registering a selector is thread-safe.
    let sel = unsafe { sel_registerName(c"superview".as_ptr()) };
    let mut chain = [0usize; 16];
    let mut v = view;
    let mut n = 0;
    while n < chain.len() && !v.is_null() {
        chain[n] = v as usize;
        n += 1;
        // SAFETY: as above.
        v = unsafe { superview(v, sel) };
    }
    with(|r| {
        chain[..n]
            .iter()
            .find_map(|v| r.hosts.iter().find(|(h, _)| h == v).map(|(_, t)| t.clone()))
    })
}

unsafe extern "C" fn timed_draw_rect(this: Id, cmd: Sel, dirty: CGRect) {
    // SAFETY: AppKit calls `drawRect:` with a live view, on the main thread.
    let original = original_for(unsafe { object_getClass(this) });
    let Some(original) = original else {
        return;
    };
    let outer = DEPTH.with(|d| {
        let n = d.get();
        d.set(n + 1);
        n == 0
    });
    let began = Instant::now();
    // SAFETY: the class's own `drawRect:`, with AppKit's arguments.
    unsafe { original(this, cmd, dirty) };
    let took = began.elapsed();
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    if outer {
        // SAFETY: `this` is live for the call.
        if let Some(t) = unsafe { timing_above(this) } {
            t.add_paint(took);
        }
    }
}
