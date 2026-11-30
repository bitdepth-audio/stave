//! A VST3 editor: `IEditController::createView("editor")`, attached as
//! an `NSView` child, with a host [`PlugFrame`] so the plugin can ask to
//! resize.
//!
//! Spec order: `setFrame` before `attached`; on teardown `removed`,
//! `setFrame(null)`, then the view and controller references go. All
//! of it runs before the plugin instance is released (the
//! [`Editor`](crate::Editor)'s owner keeps the instance alive past it).

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use stave_vst3_sys::{
    FUnknown, IEditControllerVtbl, IPlugFrameVtbl, IPlugViewVtbl, Tresult, Tuid, ViewRect,
    IID_FUNKNOWN, IID_IEDIT_CONTROLLER, IID_IPLUG_FRAME, K_INVALID_ARGUMENT, K_NO_INTERFACE,
    K_RESULT_OK, K_RESULT_TRUE,
};

use super::appkit::Id;
use crate::EditorError;

/// The `FUnknown` prefix every VST3 vtable starts with.
#[repr(C)]
struct UnknownVtbl {
    query_interface: unsafe extern "C" fn(*mut FUnknown, *const Tuid, *mut *mut c_void) -> Tresult,
    add_ref: unsafe extern "C" fn(*mut FUnknown) -> u32,
    release: unsafe extern "C" fn(*mut FUnknown) -> u32,
}

/// An object's vtable, viewed as `V`.
///
/// # Safety
/// `obj` is a live COM object whose vtable starts with `V`'s layout.
unsafe fn vtbl<'a, V>(obj: *mut FUnknown) -> &'a V {
    // SAFETY: the caller's contract; a COM object's first field points
    // at its vtable, which lives as long as the object.
    unsafe { &*(*obj).vtbl.cast::<V>() }
}

/// Drop one reference.
///
/// # Safety
/// `obj` is live and the caller owns the reference it gives up.
unsafe fn release(obj: *mut FUnknown) {
    // SAFETY: the caller's contract; every vtable starts with FUnknown.
    unsafe { (vtbl::<UnknownVtbl>(obj).release)(obj) };
}

fn size_of(r: &ViewRect) -> (i32, i32) {
    (r.right - r.left, r.bottom - r.top)
}

/// A plugin's editor view and the references it holds (see the module).
pub(crate) struct Vst3View {
    /// Our `IEditController` reference (from `queryInterface`).
    controller: *mut FUnknown,
    /// The `IPlugView` `createView` handed over.
    view: *mut FUnknown,
    /// Our reference to the host frame the view resizes through.
    frame: *mut PlugFrame,
    attached: bool,
}

impl Vst3View {
    /// Create `owner`'s editor view and give it our frame.
    ///
    /// # Safety
    /// `owner` is a live VST3 object (an edit controller, or a
    /// single-object component); main thread only.
    pub unsafe fn create(owner: *mut FUnknown) -> Result<Self, EditorError> {
        if owner.is_null() {
            return Err(EditorError::Null);
        }
        let mut ctrl: *mut c_void = ptr::null_mut();
        // SAFETY: the caller's live object; its own `queryInterface`.
        let res = unsafe {
            (vtbl::<UnknownVtbl>(owner).query_interface)(owner, &IID_IEDIT_CONTROLLER, &mut ctrl)
        };
        if res != K_RESULT_OK || ctrl.is_null() {
            return Err(EditorError::NoEditController);
        }
        let controller = ctrl.cast::<FUnknown>();
        // SAFETY: a successful `queryInterface(IEditController)` hands
        // over one reference to an `IEditController`.
        let view = unsafe {
            (vtbl::<IEditControllerVtbl>(controller).create_view)(controller, c"editor".as_ptr())
        };
        if view.is_null() {
            // SAFETY: the reference `queryInterface` gave us.
            unsafe { release(controller) };
            return Err(EditorError::NoEditor);
        }
        let editor = Vst3View {
            controller,
            view,
            frame: PlugFrame::new(),
            attached: false,
        };
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: `createView` returns an `IPlugView` it handed us one
        // reference to; `rect` is a valid out-param.
        unsafe { (editor.view_vtbl().get_size)(view, &mut rect) };
        let (w, h) = size_of(&rect);
        if w <= 0 || h <= 0 {
            return Err(EditorError::EmptySize);
        }
        editor.frame().store(w, h);
        // SAFETY: the live view; the frame outlives the view's use of it
        // (it is refcounted, and `Drop` clears it before releasing ours).
        let res = unsafe { (editor.view_vtbl().set_frame)(view, editor.frame.cast()) };
        if res != K_RESULT_OK {
            return Err(EditorError::Refused {
                call: "IPlugView::setFrame",
                result: res,
            });
        }
        Ok(editor)
    }

    fn view_vtbl(&self) -> &IPlugViewVtbl {
        // SAFETY: `view` is the live `IPlugView` this owns a reference to.
        unsafe { vtbl(self.view) }
    }

    fn frame(&self) -> &PlugFrame {
        // SAFETY: we hold one of its references until `Drop`.
        unsafe { &*self.frame }
    }

    /// Attach the view into `parent`.
    ///
    /// # Safety
    /// `parent` is a live NSView that outlives this value; main thread.
    pub unsafe fn attach(&mut self, parent: Id) -> Result<(), EditorError> {
        // SAFETY: the live view; the caller's live NSView.
        let res = unsafe { (self.view_vtbl().attached)(self.view, parent, c"NSView".as_ptr()) };
        if res != K_RESULT_OK {
            return Err(EditorError::Refused {
                call: "IPlugView::attached",
                result: res,
            });
        }
        self.attached = true;
        Ok(())
    }

    /// The view's size in points (its latest `resizeView`, else
    /// `getSize` at open).
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = self.frame().load();
        (f64::from(w), f64::from(h))
    }

    /// Whether the plugin resized itself since the last call.
    pub fn take_resized(&self) -> bool {
        self.frame().resized.swap(false, Ordering::Relaxed)
    }
}

impl Drop for Vst3View {
    fn drop(&mut self) {
        // SAFETY: the live view, controller and frame this owns one
        // reference each to, released once, in spec order.
        unsafe {
            if self.attached {
                (self.view_vtbl().removed)(self.view);
            }
            (self.view_vtbl().set_frame)(self.view, ptr::null_mut());
            release(self.view);
            release(self.controller);
            release(self.frame.cast());
        }
    }
}

/// The host's `IPlugFrame`: records the size a view asks for and
/// answers with the view's `onSize`. Refcounted (the plugin may keep a
/// reference past [`Vst3View`]); freed when the last one goes.
#[repr(C)]
struct PlugFrame {
    vtbl: *const IPlugFrameVtbl,
    refs: AtomicU32,
    /// The view's size: width in the high half, height in the low.
    size: AtomicU64,
    /// A `resizeView` the app hasn't seen yet.
    resized: AtomicBool,
}

static PLUG_FRAME_VTBL: IPlugFrameVtbl = IPlugFrameVtbl {
    query_interface: frame_query_interface,
    add_ref: frame_add_ref,
    release: frame_release,
    resize_view: frame_resize_view,
};

impl PlugFrame {
    /// A frame with one reference (the caller's).
    fn new() -> *mut PlugFrame {
        Box::into_raw(Box::new(PlugFrame {
            vtbl: &PLUG_FRAME_VTBL,
            refs: AtomicU32::new(1),
            size: AtomicU64::new(0),
            resized: AtomicBool::new(false),
        }))
    }

    fn store(&self, w: i32, h: i32) {
        self.size.store(
            (u64::from(w as u32) << 32) | u64::from(h as u32),
            Ordering::Relaxed,
        );
    }

    fn load(&self) -> (i32, i32) {
        let s = self.size.load(Ordering::Relaxed);
        ((s >> 32) as u32 as i32, s as u32 as i32)
    }
}

/// # Safety
/// `this` is a live `PlugFrame` (the plugin holds a reference).
unsafe fn frame<'a>(this: *mut FUnknown) -> &'a PlugFrame {
    // SAFETY: the caller's contract.
    unsafe { &*this.cast::<PlugFrame>() }
}

unsafe extern "C" fn frame_query_interface(
    this: *mut FUnknown,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    if iid.is_null() || obj.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: COM's contract: `iid` and `obj` are valid pointers.
    let (iid, obj) = unsafe { (&*iid, &mut *obj) };
    if *iid == IID_FUNKNOWN || *iid == IID_IPLUG_FRAME {
        // SAFETY: a live frame (the caller holds a reference).
        unsafe { frame_add_ref(this) };
        *obj = this.cast();
        K_RESULT_OK
    } else {
        *obj = ptr::null_mut();
        K_NO_INTERFACE
    }
}

unsafe extern "C" fn frame_add_ref(this: *mut FUnknown) -> u32 {
    // SAFETY: a live frame (the caller holds a reference).
    unsafe { frame(this) }.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "C" fn frame_release(this: *mut FUnknown) -> u32 {
    // SAFETY: a live frame; the caller gives up its reference.
    let left = unsafe { frame(this) }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference: made by `Box::into_raw` in `new`.
        drop(unsafe { Box::from_raw(this.cast::<PlugFrame>()) });
    }
    left
}

/// The view asks for `new_size`: record it for the app (which lays out
/// around it next frame) and confirm with the view's `onSize`.
unsafe extern "C" fn frame_resize_view(
    this: *mut FUnknown,
    view: *mut FUnknown,
    new_size: *mut ViewRect,
) -> Tresult {
    if view.is_null() || new_size.is_null() {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: the plugin's live view and a valid rect (the call's contract).
    let (w, h) = size_of(unsafe { &*new_size });
    if w <= 0 || h <= 0 {
        return K_INVALID_ARGUMENT;
    }
    // SAFETY: a live frame (the plugin holds a reference).
    let frame = unsafe { frame(this) };
    frame.store(w, h);
    frame.resized.store(true, Ordering::Relaxed);
    // SAFETY: `view` is the live `IPlugView` asking (the call's contract).
    unsafe { (vtbl::<IPlugViewVtbl>(view).on_size)(view, new_size) };
    K_RESULT_TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_packs_sizes_and_counts_references() {
        let f = PlugFrame::new();
        let unknown = f.cast::<FUnknown>();
        // SAFETY: the frame we just made, one reference held.
        unsafe {
            (*f).store(1200, 800);
            assert_eq!((*f).load(), (1200, 800));
            let mut out: *mut c_void = ptr::null_mut();
            assert_eq!(
                frame_query_interface(unknown, &IID_IPLUG_FRAME, &mut out),
                K_RESULT_OK
            );
            assert_eq!(out, unknown.cast());
            assert_eq!(
                frame_query_interface(unknown, &IID_IEDIT_CONTROLLER, &mut out),
                K_NO_INTERFACE
            );
            assert!(out.is_null());
            assert_eq!(frame_release(unknown), 1, "the query's reference");
            assert_eq!(frame_release(unknown), 0, "freed");
        }
    }
}
