//! A VST3 editor: `IEditController::createView("editor")`, attached to
//! a native parent of the platform's type (`NSView`, `HWND`), with a
//! host [`PlugFrame`] so the plugin can ask to resize.
//!
//! Spec order: `setFrame` before `attached`; on teardown `removed`,
//! `setFrame(null)`, then the view and controller references go. All
//! of it runs before the plugin instance is released (the
//! [`Editor`](crate::Editor)'s owner keeps the instance alive past it).

use std::ffi::{c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use stave_vst3_sys::{
    FUnknown, IEditControllerVtbl, IPlugFrameVtbl, IPlugViewContentScaleSupportVtbl, IPlugViewVtbl,
    Tresult, Tuid, ViewRect, IID_FUNKNOWN, IID_IEDIT_CONTROLLER, IID_IPLUG_FRAME,
    IID_IPLUG_VIEW_CONTENT_SCALE_SUPPORT, K_INVALID_ARGUMENT, K_NO_INTERFACE, K_RESULT_OK,
    K_RESULT_TRUE,
};

use crate::EditorError;

/// The `FUnknown` prefix every VST3 vtable starts with.
#[repr(C)]
pub(super) struct UnknownVtbl {
    query_interface: unsafe extern "C" fn(*mut FUnknown, *const Tuid, *mut *mut c_void) -> Tresult,
    pub add_ref: unsafe extern "C" fn(*mut FUnknown) -> u32,
    release: unsafe extern "C" fn(*mut FUnknown) -> u32,
}

/// An object's vtable, viewed as `V`.
///
/// # Safety
/// `obj` is a live COM object whose vtable starts with `V`'s layout.
pub(super) unsafe fn vtbl<'a, V>(obj: *mut FUnknown) -> &'a V {
    // SAFETY: the caller's contract; a COM object's first field points
    // at its vtable, which lives as long as the object.
    unsafe { &*(*obj).vtbl.cast::<V>() }
}

/// Drop one reference.
///
/// # Safety
/// `obj` is live and the caller owns the reference it gives up.
pub(super) unsafe fn release(obj: *mut FUnknown) {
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
        if !editor.measure() {
            return Err(EditorError::EmptySize);
        }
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

    /// The size the view reports now, kept as the editor's size. False
    /// (and the size kept) when it reports none.
    pub fn measure(&self) -> bool {
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: the live `IPlugView` this owns a reference to; `rect`
        // is a valid out-param.
        unsafe { (self.view_vtbl().get_size)(self.view, &mut rect) };
        let (w, h) = size_of(&rect);
        if w <= 0 || h <= 0 {
            return false;
        }
        self.frame().store(w, h);
        true
    }

    /// Attach the view into `parent`, a native view of type `platform`
    /// (`kPlatformTypeNSView`, `kPlatformTypeHWND`).
    ///
    /// # Safety
    /// `parent` is a live view of that type that outlives this value;
    /// main thread.
    pub unsafe fn attach(
        &mut self,
        parent: *mut c_void,
        platform: &'static CStr,
    ) -> Result<(), EditorError> {
        // SAFETY: the live view; the caller's live parent of this type.
        let res = unsafe { (self.view_vtbl().attached)(self.view, parent, platform.as_ptr()) };
        if res != K_RESULT_OK {
            return Err(EditorError::Refused {
                call: "IPlugView::attached",
                result: res,
            });
        }
        self.attached = true;
        Ok(())
    }

    /// The view's size in the host's unit (its latest `resizeView`,
    /// else the last `getSize`).
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = self.frame().load();
        (f64::from(w), f64::from(h))
    }

    /// Whether the plugin resized itself since the last call.
    pub fn take_resized(&self) -> bool {
        self.frame().resized.swap(false, Ordering::Relaxed)
    }
}

impl Vst3View {
    /// Ask the view to draw at `scale` device pixels per point
    /// (`IPlugViewContentScaleSupport`), and take the size it then
    /// reports as the editor's (not as a resize of the plugin's own).
    /// False when the view has no such interface or refuses.
    pub fn set_scale(&self, scale: f64) -> bool {
        let mut support: *mut c_void = ptr::null_mut();
        // SAFETY: the live view's own `queryInterface`.
        let found = unsafe {
            (vtbl::<UnknownVtbl>(self.view).query_interface)(
                self.view,
                &IID_IPLUG_VIEW_CONTENT_SCALE_SUPPORT,
                &mut support,
            )
        };
        if found != K_RESULT_OK || support.is_null() {
            return false;
        }
        let support = support.cast::<FUnknown>();
        // SAFETY: a successful query hands over one reference to an
        // `IPlugViewContentScaleSupport`, released after the call.
        let res =
            unsafe {
                let res = (vtbl::<IPlugViewContentScaleSupportVtbl>(support)
                    .set_content_scale_factor)(support, scale as f32);
                release(support);
                res
            };
        if res != K_RESULT_OK {
            return false;
        }
        self.measure();
        self.frame().resized.store(false, Ordering::Relaxed);
        true
    }
}

impl Vst3View {
    /// Resize the view to about `w` × `h` (`canResize`, then
    /// `checkSizeConstraint` and `onSize`), and keep the size it takes as
    /// the editor's. `None` when the view cannot resize or refuses.
    pub fn resize_to(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        let (cw, ch) = self.constrain(w, h)?;
        self.apply_size(cw, ch)
    }

    /// The size the view would take for about `w` × `h` (`canResize`,
    /// `checkSizeConstraint`), without resizing it. `None` when it cannot
    /// resize.
    pub fn constrain(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        // SAFETY: the live `IPlugView` this owns a reference to.
        if unsafe { (self.view_vtbl().can_resize)(self.view) } != K_RESULT_TRUE {
            return None;
        }
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: w.round().max(1.0) as i32,
            bottom: h.round().max(1.0) as i32,
        };
        // SAFETY: as above; `rect` is a valid in/out param. The view may
        // move the rect to the nearest size it allows.
        unsafe { (self.view_vtbl().check_size_constraint)(self.view, &mut rect) };
        let (cw, ch) = size_of(&rect);
        if cw <= 0 || ch <= 0 {
            return None;
        }
        Some((f64::from(cw), f64::from(ch)))
    }

    /// Resize the view to `w` × `h` (`onSize`), a size [`constrain`]
    /// returned, and keep it as the editor's.
    ///
    /// [`constrain`]: Self::constrain
    pub fn apply_size(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        let (cw, ch) = (w.round() as i32, h.round() as i32);
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        };
        // SAFETY: the live `IPlugView`; `rect` is a valid in/out param.
        if unsafe { (self.view_vtbl().on_size)(self.view, &mut rect) } != K_RESULT_OK {
            return None;
        }
        self.frame().store(cw, ch);
        // Our own resize, not the plugin's: nothing for the app to take.
        self.frame().resized.store(false, Ordering::Relaxed);
        Some((f64::from(cw), f64::from(ch)))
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
            // What the plugin left on the run loop goes with its editor.
            #[cfg(all(unix, not(target_os = "macos")))]
            super::run_loop::RunLoop::forget(self.frame().run_loop);
            release(self.frame.cast());
        }
    }
}

/// The host's `IPlugFrame`: records the size a view asks for and
/// answers with the view's `onSize`; on Linux it also hands out the
/// host's `IRunLoop`. Refcounted (the plugin may keep a reference past
/// [`Vst3View`]); freed when the last one goes.
#[repr(C)]
struct PlugFrame {
    vtbl: *const IPlugFrameVtbl,
    refs: AtomicU32,
    /// The view's size: width in the high half, height in the low.
    size: AtomicU64,
    /// A `resizeView` the app hasn't seen yet.
    resized: AtomicBool,
    /// The run loop an X11 view joins (one reference, the frame's).
    #[cfg(all(unix, not(target_os = "macos")))]
    run_loop: *mut FUnknown,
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
            #[cfg(all(unix, not(target_os = "macos")))]
            run_loop: super::run_loop::RunLoop::make(),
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
        return K_RESULT_OK;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if *iid == stave_vst3_sys::IID_IRUN_LOOP {
        // SAFETY: a live frame, and the run loop it holds a reference to.
        let run_loop = unsafe { frame(this) }.run_loop;
        // SAFETY: as above; the caller gets a reference of its own.
        unsafe { (vtbl::<UnknownVtbl>(run_loop).add_ref)(run_loop) };
        *obj = run_loop.cast();
        return K_RESULT_OK;
    }
    *obj = ptr::null_mut();
    K_NO_INTERFACE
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
        let frame = unsafe { Box::from_raw(this.cast::<PlugFrame>()) };
        #[cfg(all(unix, not(target_os = "macos")))]
        // SAFETY: the frame's own reference to its run loop.
        unsafe {
            release(frame.run_loop)
        };
        drop(frame);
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

    /// A view that only records the `onSize` its frame answers with.
    #[repr(C)]
    struct SizedView {
        vtbl: *const IPlugViewVtbl,
        sized: std::cell::Cell<Option<(i32, i32)>>,
    }

    unsafe extern "C" fn no_interface(
        _: *mut FUnknown,
        _: *const Tuid,
        _: *mut *mut c_void,
    ) -> Tresult {
        K_NO_INTERFACE
    }
    unsafe extern "C" fn one(_: *mut FUnknown) -> u32 {
        1
    }
    unsafe extern "C" fn ok(_: *mut FUnknown) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn ok_type(_: *mut FUnknown, _: stave_vst3_sys::FidString) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn ok_parent(
        _: *mut FUnknown,
        _: *mut c_void,
        _: stave_vst3_sys::FidString,
    ) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn ok_wheel(_: *mut FUnknown, _: f32) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn ok_key(_: *mut FUnknown, _: i16, _: i16, _: i16) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn ok_rect(_: *mut FUnknown, _: *mut ViewRect) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn ok_focus(_: *mut FUnknown, _: stave_vst3_sys::TBool) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn ok_frame(_: *mut FUnknown, _: *mut FUnknown) -> Tresult {
        K_RESULT_OK
    }
    unsafe extern "C" fn record_size(this: *mut FUnknown, size: *mut ViewRect) -> Tresult {
        // SAFETY: `this` is the test's `SizedView`; `size` the frame's rect.
        unsafe { (*this.cast::<SizedView>()).sized.set(Some(size_of(&*size))) };
        K_RESULT_OK
    }

    static SIZED_VIEW_VTBL: IPlugViewVtbl = IPlugViewVtbl {
        query_interface: no_interface,
        add_ref: one,
        release: one,
        is_platform_type_supported: ok_type,
        attached: ok_parent,
        removed: ok,
        on_wheel: ok_wheel,
        on_key_down: ok_key,
        on_key_up: ok_key,
        get_size: ok_rect,
        on_size: record_size,
        on_focus: ok_focus,
        set_frame: ok_frame,
        can_resize: ok,
        check_size_constraint: ok_rect,
    };

    /// A view that draws at the scale its host says, twice the size
    /// per unit of scale, and asks its frame for that size (as the
    /// interface has it), or refuses every scale.
    #[repr(C)]
    struct ScaledView {
        vtbl: *const IPlugViewVtbl,
        /// The same object as its own `IPlugViewContentScaleSupport`.
        support: *const IPlugViewContentScaleSupportVtbl,
        frame: std::cell::Cell<*mut FUnknown>,
        scale: std::cell::Cell<f32>,
        takes_a_scale: bool,
    }

    impl ScaledView {
        const BASE: (i32, i32) = (400, 300);

        fn rect(&self) -> ViewRect {
            let px = |points: i32| (points as f32 * self.scale.get()).round() as i32;
            ViewRect {
                left: 0,
                top: 0,
                right: px(Self::BASE.0),
                bottom: px(Self::BASE.1),
            }
        }
    }

    unsafe extern "C" fn scaled_query(
        this: *mut FUnknown,
        iid: *const Tuid,
        obj: *mut *mut c_void,
    ) -> Tresult {
        // SAFETY: `this` is the test's `ScaledView`; valid pointers.
        unsafe {
            if *iid == IID_IPLUG_VIEW_CONTENT_SCALE_SUPPORT {
                *obj = (&raw const (*this.cast::<ScaledView>()).support)
                    .cast_mut()
                    .cast();
                K_RESULT_OK
            } else {
                *obj = ptr::null_mut();
                K_NO_INTERFACE
            }
        }
    }
    unsafe extern "C" fn scaled_size(this: *mut FUnknown, size: *mut ViewRect) -> Tresult {
        // SAFETY: `this` is the test's `ScaledView`; `size` an out-param.
        unsafe { *size = (*this.cast::<ScaledView>()).rect() };
        K_RESULT_OK
    }
    unsafe extern "C" fn scaled_frame(this: *mut FUnknown, frame: *mut FUnknown) -> Tresult {
        // SAFETY: `this` is the test's `ScaledView`.
        unsafe { (*this.cast::<ScaledView>()).frame.set(frame) };
        K_RESULT_OK
    }
    unsafe extern "C" fn scaled_set(support: *mut FUnknown, factor: f32) -> Tresult {
        // SAFETY: `support` points at the `support` field of the test's
        // `ScaledView`, one pointer after its start; its frame is the
        // live one `setFrame` gave it.
        unsafe {
            let view = support.cast::<*const c_void>().sub(1).cast::<ScaledView>();
            if !(*view).takes_a_scale {
                return stave_vst3_sys::K_RESULT_FALSE;
            }
            (*view).scale.set(factor);
            let frame = (*view).frame.get();
            let mut rect = (*view).rect();
            (vtbl::<IPlugFrameVtbl>(frame).resize_view)(frame, view.cast(), &mut rect)
        };
        K_RESULT_OK
    }

    static SCALED_VIEW_VTBL: IPlugViewVtbl = IPlugViewVtbl {
        query_interface: scaled_query,
        get_size: scaled_size,
        on_size: ok_rect,
        set_frame: scaled_frame,
        ..SIZED_VIEW_VTBL
    };
    static SCALE_SUPPORT_VTBL: IPlugViewContentScaleSupportVtbl =
        IPlugViewContentScaleSupportVtbl {
            query_interface: no_interface,
            add_ref: one,
            release: one,
            set_content_scale_factor: scaled_set,
        };

    /// A `Vst3View` around `view` (which also stands in for its
    /// controller: only `release` is ever called on that).
    fn hosted(view: &ScaledView) -> Vst3View {
        let unknown = ptr::from_ref(view).cast_mut().cast::<FUnknown>();
        let hosted = Vst3View {
            controller: unknown,
            view: unknown,
            frame: PlugFrame::new(),
            attached: false,
        };
        assert!(hosted.measure());
        // SAFETY: the live mock view and the frame `hosted` owns.
        unsafe { (hosted.view_vtbl().set_frame)(unknown, hosted.frame.cast()) };
        hosted
    }

    #[test]
    fn a_scale_the_host_says_changes_the_size_and_is_no_resize_of_the_plugins_own() {
        let view = ScaledView {
            vtbl: &SCALED_VIEW_VTBL,
            support: &SCALE_SUPPORT_VTBL,
            frame: std::cell::Cell::new(ptr::null_mut()),
            scale: std::cell::Cell::new(1.0),
            takes_a_scale: true,
        };
        let hosted = hosted(&view);
        assert_eq!(hosted.size(), (400.0, 300.0));
        assert!(hosted.set_scale(1.5), "the view takes the scale");
        assert_eq!(view.scale.get(), 1.5);
        assert_eq!(hosted.size(), (600.0, 450.0), "its size follows");
        assert!(
            !hosted.take_resized(),
            "the view asked its frame for the size, but the host began it"
        );
        // A resize the plugin begins is still heard.
        let mut asked = ViewRect {
            left: 0,
            top: 0,
            right: 640,
            bottom: 480,
        };
        // SAFETY: the live frame and the mock view.
        unsafe { frame_resize_view(hosted.frame.cast(), hosted.view, &mut asked) };
        assert!(hosted.take_resized());
    }

    #[test]
    fn a_view_that_refuses_a_scale_keeps_its_size() {
        let view = ScaledView {
            vtbl: &SCALED_VIEW_VTBL,
            support: &SCALE_SUPPORT_VTBL,
            frame: std::cell::Cell::new(ptr::null_mut()),
            scale: std::cell::Cell::new(1.0),
            takes_a_scale: false,
        };
        let hosted = hosted(&view);
        assert!(!hosted.set_scale(2.0));
        assert_eq!(hosted.size(), (400.0, 300.0));
        // A view with no such interface at all.
        let plain = SizedView {
            vtbl: &SIZED_VIEW_VTBL,
            sized: std::cell::Cell::new(None),
        };
        let unknown = ptr::from_ref(&plain).cast_mut().cast::<FUnknown>();
        let hosted = Vst3View {
            controller: unknown,
            view: unknown,
            frame: PlugFrame::new(),
            attached: false,
        };
        assert!(!hosted.set_scale(2.0), "no IPlugViewContentScaleSupport");
    }

    #[test]
    fn a_view_that_asks_for_a_size_gets_it_and_the_app_hears_once() {
        let view = SizedView {
            vtbl: &SIZED_VIEW_VTBL,
            sized: std::cell::Cell::new(None),
        };
        let view_ptr = ptr::from_ref(&view).cast_mut().cast::<FUnknown>();
        let f = PlugFrame::new();
        let unknown = f.cast::<FUnknown>();
        let rect = |w, h| ViewRect {
            left: 10,
            top: 20,
            right: 10 + w,
            bottom: 20 + h,
        };
        // SAFETY: the frame we just made, one reference held; a live view.
        unsafe {
            (*f).store(400, 300);
            assert_eq!(
                frame_resize_view(unknown, view_ptr, &mut rect(640, 480)),
                K_RESULT_TRUE
            );
            assert_eq!(
                (*f).load(),
                (640, 480),
                "the editor's size is the asked one"
            );
            assert_eq!(view.sized.take(), Some((640, 480)), "answered with onSize");
            assert!((*f).resized.swap(false, Ordering::Relaxed), "told once");
            assert!(!(*f).resized.load(Ordering::Relaxed));

            assert_eq!(
                frame_resize_view(unknown, view_ptr, &mut rect(0, 480)),
                K_INVALID_ARGUMENT,
                "an empty size is refused"
            );
            assert_eq!((*f).load(), (640, 480));
            assert_eq!(view.sized.take(), None);
            assert!(!(*f).resized.load(Ordering::Relaxed));
            assert_eq!(frame_release(unknown), 0, "freed");
        }
    }
}
