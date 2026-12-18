//! [`FaceView`]: a `stave_face::Face` in one NSView the size of the face.
//! It renders the face runtime's canvas, forwards the pointer (down,
//! drag, up, wheel, hover, exit) and keys with their modifiers and click
//! count — each as a `stave_face::Act`, recorded to the file
//! `STAVE_FACE_TRACE` names so a session replays as a test — sets
//! the cursor the runtime asks for, and paces repaints to the display
//! vsync (`CADisplayLink` / `CVDisplayLink`) only when the view is
//! visible and the runtime reports damage. Everything the face reads and
//! writes goes through its [`Controller`]; the view is a window, a
//! pointer, a blit and text.
//!
//! One root reaches the face from Objective-C: the NSView's `face` ivar,
//! a counted reference to the view's [`Shared`] state. Every callback
//! takes its own count for the duration of the call, so a callback that
//! (through the host) closes the editor never frees what it is using; a
//! callback that arrives while another is running (a nested event loop)
//! is dropped; a face that panics goes still, and the host lives.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::boxed::Box;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use stave_core::Controller;
use stave_face::{Act, Cursor, Damage, Face, Key, Mods, Runtime};
use stave_raster::Canvas;
use stave_ui::layout::Rect;
use stave_ui::scene::{pt, Pt};

use crate::cf::{CGPoint, CGRect, CGSize};
use crate::objc::{
    class, define_class, guard, ivar_offset, sel, send, Args, ClassRef, MainThread, Obj, ObjcBool,
    Ret, Retained, Sel, YES,
};
use crate::offscreen::{Blitter, CoreText};
use crate::pacing::Pacer;

/// What a key press does: return a face to show instead (the view, and
/// its window, resize to it), or `None` to keep the current one.
pub type OnKey = Box<dyn FnMut(u16) -> Option<Face>>;

/// A face shown in an NSView, over its controller. Create it, read its
/// [`size`](Self::size), [`attach`](Self::attach) it to a parent view;
/// dropping it (or [`detach`](Self::detach)) removes the view.
///
/// Not `Send`: a view lives and dies on the thread that attaches it,
/// which must be the main thread.
pub struct FaceView {
    shared: Rc<Shared>,
    mount: Option<Mount>,
}

/// What the NSView's callbacks reach: the controller, and the face's
/// runtime behind the reentrancy guard (`try_borrow_mut`).
struct Shared {
    controller: Box<dyn Controller>,
    ui: RefCell<Ui>,
    /// Set when face code panicked: the view stops calling it.
    broken: Cell<bool>,
}

struct Ui {
    runtime: Runtime,
    /// Where every event is recorded, when `STAVE_FACE_TRACE` names a
    /// file (a session that replays as a test: `stave_face::Trace`).
    trace: Option<std::fs::File>,
    /// `STAVE_FACE_SNAPSHOT` has been written for this face.
    snapshot_taken: bool,
    /// Persistent CoreText painter and CoreGraphics blitter, declared
    /// before `canvas` so their CF handles release before `canvas` drops.
    text: CoreText,
    blitter: Blitter,
    canvas: Canvas,
    canvas_scale_bits: u64,
    canvas_gen: u64,
    paints: u64,
    /// The clock animations read: seconds since the face was shown.
    opened: Instant,
    on_key: Option<OnKey>,
}

impl Ui {
    fn time(&self) -> f64 {
        self.opened.elapsed().as_secs_f64()
    }

    /// Send `act` to the face (the one path every event takes), and
    /// record it when tracing.
    fn act(&mut self, controller: &dyn Controller, act: Act) -> bool {
        if let Some(file) = self.trace.as_mut() {
            use std::io::Write;
            // A trace is a convenience: a full disk never stops the face.
            let _ = writeln!(file, "{act}");
        }
        self.runtime.apply(controller, &act)
    }
}

/// Seconds a face runs before `STAVE_FACE_SNAPSHOT` takes its picture
/// (meters and animations under way).
const SNAPSHOT_AFTER: f64 = 1.0;

impl Ui {
    /// Once the face has run [`SNAPSHOT_AFTER`], write its picture to the
    /// PNG `STAVE_FACE_SNAPSHOT` names (once per face): the editor exactly
    /// as the face draws it, offscreen — never a capture of the screen,
    /// so nothing over or under the window can appear in it.
    fn snapshot_when_settled(&mut self, controller: &dyn Controller, scale: f64) {
        if self.snapshot_taken || self.time() < SNAPSHOT_AFTER {
            return;
        }
        self.snapshot_taken = true;
        if let Some(path) = std::env::var_os("STAVE_FACE_SNAPSHOT") {
            // Best effort: a tool waiting on the file reports its absence.
            let t = self.time();
            let _ = std::fs::write(path, snapshot(&mut self.runtime, controller, scale, t));
        }
    }
}

/// The face drawn offscreen at `scale`, as PNG bytes.
pub(crate) fn snapshot(
    runtime: &mut Runtime,
    controller: &dyn Controller,
    scale: f64,
    time: f64,
) -> Vec<u8> {
    let mut canvas = Canvas::new(0, 0);
    runtime.render(
        controller,
        scale,
        time,
        &mut canvas,
        &mut CoreText::new(scale),
    );
    stave_raster::png::encode(&canvas)
}

/// The trace file `STAVE_FACE_TRACE` names, appended to (a header line
/// marks each face opened).
fn trace_file(size: (f64, f64)) -> Option<std::fs::File> {
    use std::io::Write;
    let path = std::env::var_os("STAVE_FACE_TRACE")?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    let _ = writeln!(file, "# face {}×{} pt", size.0, size.1);
    Some(file)
}

impl FaceView {
    /// `face` over `controller`. Touches no Cocoa until `attach`.
    pub fn new(face: Face, controller: Box<dyn Controller>) -> Self {
        let runtime = Runtime::new(face, &crate::text::SystemFonts);
        let trace = trace_file(runtime.size());
        FaceView {
            shared: Rc::new(Shared {
                controller,
                ui: RefCell::new(Ui {
                    runtime,
                    trace,
                    snapshot_taken: false,
                    text: CoreText::new(2.0),
                    blitter: Blitter::default(),
                    canvas: Canvas::new(0, 0),
                    canvas_scale_bits: 0,
                    canvas_gen: 0,
                    paints: 0,
                    opened: Instant::now(),
                    on_key: None,
                }),
                broken: Cell::new(false),
            }),
            mount: None,
        }
    }

    /// Hand every key press to `on_key` (a stand-alone window's keys; a
    /// plugin window's belong to the host, so without one they go on to
    /// the next responder).
    pub fn on_key(&mut self, on_key: impl FnMut(u16) -> Option<Face> + 'static) {
        self.shared.ui.borrow_mut().on_key = Some(Box::new(on_key));
    }

    /// The face as it draws now, offscreen at `scale` px/pt, as PNG bytes.
    pub fn snapshot(&self, scale: f64) -> Vec<u8> {
        let mut ui = self.shared.ui.borrow_mut();
        let t = ui.time();
        snapshot(&mut ui.runtime, &*self.shared.controller, scale, t)
    }

    /// How many times AppKit has called `drawRect:` on this view.
    #[doc(hidden)]
    pub fn paint_count(&self) -> u64 {
        self.shared.ui.borrow().paints
    }

    /// The face's size in points.
    pub fn size(&self) -> (f64, f64) {
        self.shared.ui.borrow().runtime.size()
    }

    /// The controller the face reads and writes.
    pub fn controller(&self) -> &dyn Controller {
        &*self.shared.controller
    }

    /// Show the face in `parent` (replacing any earlier attachment). A
    /// null parent shows nothing.
    ///
    /// Never panics: off the main thread, when AppKit refuses an object
    /// the view needs, or when face code panics on the way, the window is
    /// refused with an [`AttachError`] and nothing is shown — a GUI fault
    /// never unwinds into the wrapper, whose panic latch would silence
    /// the audio instance.
    ///
    /// # Safety
    /// `parent` is null or a live NSView.
    pub unsafe fn attach(&mut self, parent: *mut c_void) -> Result<(), AttachError> {
        self.detach();
        let Some(parent) = Obj::from_ptr(parent) else {
            return Ok(());
        };
        let main = MainThread::new().ok_or(AttachError::NotMainThread)?;
        guard(Err(AttachError::Panicked), || {
            let size = {
                let mut ui = self
                    .shared
                    .ui
                    .try_borrow_mut()
                    .map_err(|_| AttachError::Busy)?;
                ui.opened = Instant::now();
                ui.runtime.size()
            };
            // SAFETY: this function's contract; on the main thread.
            self.mount = Some(unsafe { Mount::new(main, parent, &self.shared, size) }?);
            Ok(())
        })
    }

    /// Remove the view from its parent and stop its display link.
    pub fn detach(&mut self) {
        if let Some(mount) = self.mount.take() {
            mount.remove();
        }
    }

    /// The NSView, while attached (a stand-alone window makes it first
    /// responder).
    pub(crate) fn ns_view(&self) -> Option<Obj> {
        self.mount.as_ref().map(|m| m.view.get())
    }
}

/// Why [`FaceView::attach`] refused the window. Only the editor is
/// refused: the host gets a failure code, the audio instance keeps
/// processing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttachError {
    /// Called off the main thread (AppKit is main-thread only).
    NotMainThread,
    /// Called from inside one of the view's own callbacks.
    Busy,
    /// AppKit or CoreFoundation returned nil for the object named.
    Refused(&'static str),
    /// Face code panicked while the view was being made (the panic hook
    /// has reported it).
    Panicked,
}

impl core::fmt::Display for AttachError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AttachError::NotMainThread => {
                f.write_str("a face view is attached on the main thread only")
            }
            AttachError::Busy => f.write_str("the face view is busy in one of its own callbacks"),
            AttachError::Refused(what) => write!(f, "AppKit refused {what}"),
            AttachError::Panicked => f.write_str("face code panicked while the view was made"),
        }
    }
}

impl std::error::Error for AttachError {}

impl Drop for FaceView {
    fn drop(&mut self) {
        self.detach();
    }
}

// --------------------------------------------------------- the mount

/// The NSView in its parent, and its display-synchronized frame pacer.
struct Mount {
    view: Retained,
    pacer: Box<Pacer>,
}

impl Mount {
    /// # Safety
    /// `parent` is a live NSView.
    unsafe fn new(
        main: MainThread,
        parent: Obj,
        shared: &Rc<Shared>,
        (w, h): (f64, f64),
    ) -> Result<Self, AttachError> {
        let class = face_view_class();
        // SAFETY: `alloc` and `initWithFrame:` on an NSView subclass, on
        // the main thread (an `init` that returns nil releases the
        // allocation itself).
        let view = unsafe {
            let raw: Option<Obj> = send(class.class.0, sel!(c"alloc"), ());
            let raw = raw.ok_or(AttachError::Refused("the face NSView (alloc)"))?;
            let view: Option<Obj> =
                send(raw, sel!(c"initWithFrame:"), (CGRect::new(0.0, 0.0, w, h),));
            Retained::from_owned(
                view.ok_or(AttachError::Refused("the face NSView (initWithFrame:)"))?,
            )
        };
        // Everything that can fail comes before the view takes a count of
        // `shared` or joins its parent, so on a refusal dropping what was
        // made is the whole cleanup.
        // SAFETY: a live view, on the main thread.
        unsafe { track_pointer(view.get()) }?;
        // SAFETY: `view` is a live `StaveFaceView` on the main thread.
        let pacer = Box::new(unsafe { Pacer::new(main, view.get(), tick_from_source) }?);
        // SAFETY: a fresh instance of the face view class; the references
        // the ivars hold are cleared in `remove` before `pacer` or `shared`
        // drops.
        unsafe {
            *face_slot(view.get()) = Rc::into_raw(Rc::clone(shared));
            *pacer_slot(view.get()) = &*pacer;
        }
        // SAFETY: `parent` is a live NSView (this function's contract).
        unsafe { send::<_, ()>(parent, sel!(c"addSubview:"), (view.get(),)) };
        // SAFETY: `view` is mounted on the main thread.
        unsafe { pacer.sync_visibility(view.get()) };
        Ok(Mount { view, pacer })
    }

    /// On the main thread: `Mount` is made there (`new` takes the token)
    /// and is not `Send`.
    fn remove(self) {
        // SAFETY: clear the pacer pointer first, then stop the display
        // link and notification observer before releasing `view`.
        unsafe {
            *pacer_slot(self.view.get()) = core::ptr::null();
            (*self.pacer).stop(self.view.get());
        }
        // SAFETY: `view` is a live instance of the class; the slot holds
        // the reference `new` gave it (or null).
        let shared =
            unsafe { core::mem::replace(&mut *face_slot(self.view.get()), core::ptr::null()) };
        // SAFETY: a live view in its parent, on the main thread.
        unsafe { send::<_, ()>(self.view.get(), sel!(c"removeFromSuperview"), ()) };
        drop(self.view);
        if !shared.is_null() {
            // SAFETY: the reference `new` leaked into the slot.
            drop(unsafe { Rc::from_raw(shared) });
        }
    }
}

/// Coalesced vsync callback from `CVDisplayLink`'s `CFRunLoopSource0`.
extern "C" fn tick_from_source(info: *mut c_void) {
    guard((), || {
        // SAFETY: `info` is the mount's view, live until `Pacer::stop`
        // invalidates the source; run-loop sources fire on the main thread.
        if let Some(view) = Obj::from_ptr(info).map(|v| unsafe { View::new(v) }) {
            tick_vsync(view);
        }
    });
}

/// Coalesced vsync callback from AppKit's `CADisplayLink` (`staveVsync:`).
extern "C" fn vsync_ca(this: Obj, _cmd: Sel, _link: Option<Obj>) {
    guard((), || {
        // SAFETY: AppKit invokes `CADisplayLink` targets on the main thread.
        let view = unsafe { View::new(this) };
        tick_vsync(view);
    });
}

/// Evaluate damage at most once per vsync while visible and unoccluded,
/// updating `ui.canvas` and invalidating only the damaged sub-rects inside
/// `visibleRect`.
fn tick_vsync(view: View) {
    if !view.sync_visibility() {
        return;
    }
    let visible_rect: CGRect = view.send(sel!(c"visibleRect"), ());
    if visible_rect.size.width <= 0.0 || visible_rect.size.height <= 0.0 {
        return;
    }
    let scale = view.backing_scale();
    let damage = view.with_ui(|shared, ui| {
        ui.snapshot_when_settled(&*shared.controller, scale);
        if ui.canvas_scale_bits != scale.to_bits() {
            ui.blitter.clear_image();
        }
        ui.text.scale = scale;
        let t = ui.time();
        let d = ui
            .runtime
            .update(&*shared.controller, scale, t, &mut ui.canvas, &mut ui.text);
        if !matches!(d, Damage::None) {
            ui.canvas_scale_bits = scale.to_bits();
            ui.canvas_gen = ui.canvas_gen.wrapping_add(1);
        }
        d
    });
    match damage {
        Some(Damage::Full) => {
            view.send::<_, ()>(sel!(c"setNeedsDisplayInRect:"), (visible_rect,));
        }
        Some(Damage::Parts(patches)) => {
            for patch in patches {
                if let Some(r) = View::intersect(view.to_view(patch), visible_rect) {
                    view.send::<_, ()>(sel!(c"setNeedsDisplayInRect:"), (r,));
                }
            }
        }
        Some(Damage::None) | None => {}
    }
}

// ------------------------------------------------------------ the class

/// The face view class, registered once per binary.
struct FaceViewClass {
    class: ClassRef,
    /// Byte offset of the `face` ivar: `*const Shared`, or null.
    face: isize,
    /// Byte offset of the `pacer` ivar: `*const Pacer`, or null.
    pacer: isize,
}

fn face_view_class() -> &'static FaceViewClass {
    static CLASS: OnceLock<FaceViewClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let class = define_class("StaveFaceView", c"NSView", |c| {
            c.ivar(c"face");
            c.ivar(c"pacer");
            c.method(
                sel!(c"acceptsFirstMouse:"),
                yes_for_event as extern "C" fn(Obj, Sel, Option<Obj>) -> ObjcBool,
            );
            c.method(
                sel!(c"acceptsFirstResponder"),
                yes as extern "C" fn(Obj, Sel) -> ObjcBool,
            );
            c.method(
                sel!(c"drawRect:"),
                draw_rect as extern "C" fn(Obj, Sel, CGRect),
            );
            type Hook0 = extern "C" fn(Obj, Sel);
            c.method(sel!(c"viewDidMoveToWindow"), on_visibility_hook as Hook0);
            c.method(sel!(c"viewDidHide"), on_visibility_hook as Hook0);
            c.method(sel!(c"viewDidUnhide"), on_visibility_hook as Hook0);
            type OnEvent = extern "C" fn(Obj, Sel, Option<Obj>);
            c.method(sel!(c"staveVsync:"), vsync_ca as OnEvent);
            c.method(
                sel!(c"staveWindowOcclusionChanged:"),
                on_occlusion_note as OnEvent,
            );
            c.method(sel!(c"mouseDown:"), mouse_down as OnEvent);
            c.method(sel!(c"mouseDragged:"), mouse_dragged as OnEvent);
            c.method(sel!(c"mouseUp:"), mouse_up as OnEvent);
            c.method(sel!(c"mouseMoved:"), mouse_moved as OnEvent);
            c.method(sel!(c"mouseExited:"), mouse_exited as OnEvent);
            c.method(sel!(c"scrollWheel:"), scroll_wheel as OnEvent);
            c.method(sel!(c"keyDown:"), key_down as OnEvent);
        });
        FaceViewClass {
            class: ClassRef(class),
            face: ivar_offset(class, c"face"),
            pacer: ivar_offset(class, c"pacer"),
        }
    })
}

/// The `face` ivar of a face view.
///
/// # Safety
/// `view` is a live instance of the face view class.
unsafe fn face_slot(view: Obj) -> *mut *const Shared {
    // SAFETY: the ivar lies inside the instance (this function's contract).
    unsafe { view.as_ptr().byte_offset(face_view_class().face).cast() }
}

/// The `pacer` ivar of a face view.
///
/// # Safety
/// `view` is a live instance of the face view class.
unsafe fn pacer_slot(view: Obj) -> *mut *const Pacer {
    // SAFETY: the ivar lies inside the instance (this function's contract).
    unsafe { view.as_ptr().byte_offset(face_view_class().pacer).cast() }
}

/// The face view a method was called on: live for the call, on the main
/// thread.
#[derive(Copy, Clone)]
struct View(Obj, MainThread);

/// The NSEvent a method was called with, live for the call.
#[derive(Copy, Clone)]
struct Event(Obj);

impl View {
    /// # Safety
    /// `this` is a live instance of the face view class, used on the main
    /// thread while it is live (`self` of an AppKit callback is).
    unsafe fn new(this: Obj) -> Self {
        // SAFETY: this function's contract.
        View(this, unsafe { MainThread::assume() })
    }

    /// A message to the view.
    fn send<A: Args, R: Ret>(self, sel: Sel, args: A) -> R {
        // SAFETY: a live NSView on the main thread; every call below
        // names an NSView/NSResponder method with its real signature.
        unsafe { send(self.0, sel, args) }
    }

    /// The view's state, counted for the caller: `None` once detached.
    fn shared(self) -> Option<Rc<Shared>> {
        // SAFETY: a live face view (constructor contract).
        let p = unsafe { *face_slot(self.0) };
        if p.is_null() {
            return None;
        }
        // SAFETY: a non-null slot holds the mount's counted reference, so
        // the count is at least one while we add ours.
        unsafe {
            Rc::increment_strong_count(p);
            Some(Rc::from_raw(p))
        }
    }

    /// Synchronize window occlusion observation and display-link pause
    /// state; returns `true` iff the view is effectively visible.
    fn sync_visibility(self) -> bool {
        // SAFETY: a live face view (constructor contract).
        let p = unsafe { *pacer_slot(self.0) };
        if p.is_null() {
            return false;
        }
        // SAFETY: non-null while mounted on the main thread.
        unsafe { (*p).sync_visibility(self.0) }
    }

    /// Ensure the display link will fire on the next vsync when visible
    /// (coalescing high-rate pointer/scroll/key events to 1 paint/vsync).
    fn wake_pacer(self) {
        // SAFETY: a live face view (constructor contract).
        let p = unsafe { *pacer_slot(self.0) };
        if !p.is_null() {
            // SAFETY: non-null while mounted on the main thread.
            unsafe { (*p).wake_if_visible(self.0) };
        }
    }

    /// Run `f` on the face: `None` once detached, while another callback
    /// is running (a reentrant event is dropped), or after face code
    /// panicked.
    fn with_ui<R>(self, f: impl FnOnce(&Shared, &mut Ui) -> R) -> Option<R> {
        let shared = self.shared()?;
        if shared.broken.get() {
            return None;
        }
        let mut ui = shared.ui.try_borrow_mut().ok()?;
        let result = guard(None, || Some(f(&shared, &mut ui)));
        shared.broken.set(result.is_none());
        result
    }

    fn redraw(self) {
        self.send::<_, ()>(sel!(c"setNeedsDisplay:"), (true,));
    }

    /// A face rect (y down) in the view's coordinates (y up).
    fn to_view(self, r: Rect) -> CGRect {
        let bounds: CGRect = self.send(sel!(c"bounds"), ());
        CGRect::new(r.x, bounds.size.height - (r.y + r.h), r.w, r.h)
    }

    /// Non-empty intersection of two view rects.
    fn intersect(a: CGRect, b: CGRect) -> Option<CGRect> {
        let x0 = a.origin.x.max(b.origin.x);
        let y0 = a.origin.y.max(b.origin.y);
        let x1 = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
        let y1 = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
        (x1 > x0 && y1 > y0).then(|| CGRect::new(x0, y0, x1 - x0, y1 - y0))
    }

    fn window(self) -> Option<Obj> {
        self.send(sel!(c"window"), ())
    }

    fn backing_scale(self) -> f64 {
        let Some(window) = self.window() else {
            return 2.0;
        };
        // SAFETY: the view's live window, on the main thread.
        let s: f64 = unsafe { send(window, sel!(c"backingScaleFactor"), ()) };
        if s.is_finite() && s >= 1.0 {
            s
        } else {
            2.0
        }
    }

    /// Where `event` happened, in face coordinates (y down).
    fn point(self, event: Event) -> Pt {
        let p: CGPoint = self.send(
            sel!(c"convertPoint:fromView:"),
            (event.location(), None::<Obj>),
        );
        let bounds: CGRect = self.send(sel!(c"bounds"), ());
        pt(p.x, bounds.size.height - p.y)
    }

    fn focus(self) {
        if let Some(window) = self.window() {
            // SAFETY: the view's live window, on the main thread.
            unsafe { send::<_, bool>(window, sel!(c"makeFirstResponder:"), (self.0,)) };
        }
    }

    /// Resize the view (and its window's content) to `size` points.
    fn resize(self, (w, h): (f64, f64)) {
        let size = CGSize {
            width: w,
            height: h,
        };
        self.send::<_, ()>(sel!(c"setFrameSize:"), (size,));
        if let Some(window) = self.window() {
            // SAFETY: the view's live window, on the main thread.
            unsafe { send::<_, ()>(window, sel!(c"setContentSize:"), (size,)) };
        }
    }
}

impl Event {
    /// # Safety
    /// `event` is null or the live NSEvent of the current callback.
    unsafe fn new(event: Option<Obj>) -> Option<Self> {
        event.map(Event)
    }

    fn send<R: Ret>(self, sel: Sel) -> R {
        // SAFETY: a live NSEvent (constructor contract); every call below
        // names an NSEvent property with its real type.
        unsafe { send(self.0, sel, ()) }
    }

    fn location(self) -> CGPoint {
        self.send(sel!(c"locationInWindow"))
    }

    fn mods(self) -> Mods {
        let flags: u64 = self.send(sel!(c"modifierFlags"));
        const SHIFT: u64 = 1 << 17;
        const OPTION: u64 = 1 << 19;
        const COMMAND: u64 = 1 << 20;
        Mods {
            fine: flags & (SHIFT | COMMAND) != 0,
            reset: flags & OPTION != 0,
        }
    }

    fn clicks(self) -> u32 {
        let n: i64 = self.send(sel!(c"clickCount"));
        n.clamp(1, i64::from(u32::MAX)) as u32
    }

    fn key_code(self) -> u16 {
        self.send(sel!(c"keyCode"))
    }

    /// Wheel travel in lines (positive = up).
    fn scroll_lines(self) -> f64 {
        let dy: f64 = self.send(sel!(c"scrollingDeltaY"));
        let precise: bool = self.send(sel!(c"hasPreciseScrollingDeltas"));
        if precise {
            dy / 10.0
        } else {
            dy
        }
    }
}

fn set_cursor(_main: MainThread, c: Cursor) {
    let shape = match c {
        Cursor::Arrow => sel!(c"arrowCursor"),
        Cursor::Grab => sel!(c"openHandCursor"),
        Cursor::Grabbing => sel!(c"closedHandCursor"),
        Cursor::Point => sel!(c"pointingHandCursor"),
    };
    // SAFETY: NSCursor's class properties return a shared cursor, and
    // `set` takes nothing; on the main thread (the token).
    unsafe {
        let cursor: Option<Obj> = send(class(c"NSCursor"), shape, ());
        if let Some(cursor) = cursor {
            send::<_, ()>(cursor, sel!(c"set"), ());
        }
    }
}

/// Track the pointer anywhere over the view, active even when the host
/// window is not key (plugin windows often are not).
///
/// # Safety
/// `view` is a live NSView, on the main thread.
unsafe fn track_pointer(view: Obj) -> Result<(), AttachError> {
    const MOUSE_ENTERED_EXITED: u64 = 0x01;
    const MOUSE_MOVED: u64 = 0x02;
    const ACTIVE_ALWAYS: u64 = 0x80;
    const IN_VISIBLE_RECT: u64 = 0x200;
    let options = MOUSE_ENTERED_EXITED | MOUSE_MOVED | ACTIVE_ALWAYS | IN_VISIBLE_RECT;
    // SAFETY: `alloc` + `initWithRect:options:owner:userInfo:` with their
    // real types; `addTrackingArea:` retains the area.
    unsafe {
        let raw: Option<Obj> = send(class(c"NSTrackingArea"), sel!(c"alloc"), ());
        let raw = raw.ok_or(AttachError::Refused("the tracking area (alloc)"))?;
        let area: Option<Obj> = send(
            raw,
            sel!(c"initWithRect:options:owner:userInfo:"),
            (CGRect::new(0.0, 0.0, 0.0, 0.0), options, view, None::<Obj>),
        );
        let area =
            Retained::from_owned(area.ok_or(AttachError::Refused("the tracking area (init)"))?);
        send::<_, ()>(view, sel!(c"addTrackingArea:"), (area.get(),));
    }
    Ok(())
}

// ------------------------------------------------------- the methods

fn method(this: Obj, event: Option<Obj>, body: impl FnOnce(View, Event)) {
    guard((), || {
        // SAFETY: AppKit calls a view's methods on the main thread, with
        // the live view as `self` and the live event of the call.
        let (view, event) = unsafe { (View::new(this), Event::new(event)) };
        if let Some(event) = event {
            body(view, event);
        }
    });
}

extern "C" fn yes(_this: Obj, _cmd: Sel) -> ObjcBool {
    YES
}

extern "C" fn yes_for_event(_this: Obj, _cmd: Sel, _event: Option<Obj>) -> ObjcBool {
    YES
}

extern "C" fn on_visibility_hook(this: Obj, _cmd: Sel) {
    guard((), || {
        // SAFETY: AppKit invokes NSView lifecycle hooks on the main thread.
        let view = unsafe { View::new(this) };
        view.sync_visibility();
    });
}

extern "C" fn on_occlusion_note(this: Obj, _cmd: Sel, _note: Option<Obj>) {
    guard((), || {
        // SAFETY: NSWindow occlusion notifications fire on the main thread.
        let view = unsafe { View::new(this) };
        view.sync_visibility();
    });
}

extern "C" fn draw_rect(this: Obj, _cmd: Sel, dirty: CGRect) {
    guard((), || {
        // SAFETY: AppKit invokes `drawRect:` on the main thread.
        let view = unsafe { View::new(this) };
        // If scrolling a clip view just exposed a previously clipped-out
        // face, resume its vsync pacer.
        view.wake_pacer();
        // SAFETY: NSGraphicsContext.currentContext and CGContext during drawRect:.
        let ctx: *mut c_void = unsafe {
            let Some(current) =
                send::<_, Option<Obj>>(class(c"NSGraphicsContext"), sel!(c"currentContext"), ())
            else {
                return;
            };
            send(current, sel!(c"CGContext"), ())
        };
        if ctx.is_null() {
            return;
        }
        let scale = view.backing_scale();
        view.with_ui(|shared, ui| {
            ui.paints = ui.paints.wrapping_add(1);
            let (w, h) = ui.runtime.size();
            // Populate the canvas on the initial AppKit display pass (before
            // the first vsync tick) or if the window moved to another DPI;
            // every subsequent drawRect: is a pure O(1) blit of `ui.canvas`
            // without ever calling `setNeedsDisplay:` inside `drawRect:`.
            if ui.canvas.w() == 0 || ui.canvas.h() == 0 || ui.canvas_scale_bits != scale.to_bits() {
                ui.blitter.clear_image();
                ui.text.scale = scale;
                let t = ui.time();
                ui.runtime
                    .update(&*shared.controller, scale, t, &mut ui.canvas, &mut ui.text);
                ui.canvas_scale_bits = scale.to_bits();
                ui.canvas_gen = ui.canvas_gen.wrapping_add(1);
            }
            // SAFETY: `ctx` is the current drawing pass's live CGContext.
            unsafe {
                ui.blitter.draw(ctx, &ui.canvas, ui.canvas_gen, w, h, dirty);
            }
        });
    });
}

extern "C" fn mouse_down(this: Obj, _cmd: Sel, event: Option<Obj>) {
    method(this, event, |view, event| {
        let (p, mods, clicks) = (view.point(event), event.mods(), event.clicks());
        view.focus();
        view.with_ui(|shared, ui| {
            ui.act(
                &*shared.controller,
                Act::Press {
                    at: p,
                    mods,
                    clicks,
                },
            );
            set_cursor(view.1, ui.runtime.cursor());
        });
        view.wake_pacer();
        // A file request runs its dialog outside the face's borrow: the
        // panel's modal loop keeps delivering the view's own events.
        let request = view.with_ui(|_, ui| ui.runtime.take_open()).flatten();
        if let Some(request) = request {
            if let Some(path) = crate::open_panel::choose(view.1, &request) {
                view.with_ui(|shared, _| request.deliver(path, &*shared.controller));
            }
            view.wake_pacer();
        }
    });
}

extern "C" fn mouse_dragged(this: Obj, _cmd: Sel, event: Option<Obj>) {
    method(this, event, |view, event| {
        let (p, mods) = (view.point(event), event.mods());
        view.with_ui(|shared, ui| ui.act(&*shared.controller, Act::Move { at: p, mods }));
        view.wake_pacer();
    });
}

extern "C" fn mouse_up(this: Obj, _cmd: Sel, event: Option<Obj>) {
    method(this, event, |view, event| {
        let p = view.point(event);
        view.with_ui(|shared, ui| {
            ui.act(&*shared.controller, Act::Release);
            ui.act(&*shared.controller, Act::Hover(p));
            set_cursor(view.1, ui.runtime.cursor());
        });
        view.wake_pacer();
    });
}

extern "C" fn mouse_moved(this: Obj, _cmd: Sel, event: Option<Obj>) {
    method(this, event, |view, event| {
        let p = view.point(event);
        let changed = view.with_ui(|shared, ui| {
            let changed = ui.act(&*shared.controller, Act::Hover(p));
            set_cursor(view.1, ui.runtime.cursor());
            changed
        });
        if changed == Some(true) {
            view.wake_pacer();
        }
    });
}

extern "C" fn mouse_exited(this: Obj, _cmd: Sel, event: Option<Obj>) {
    method(this, event, |view, _| {
        view.with_ui(|shared, ui| ui.act(&*shared.controller, Act::Exit));
        set_cursor(view.1, Cursor::Arrow);
        view.wake_pacer();
    });
}

extern "C" fn scroll_wheel(this: Obj, _cmd: Sel, event: Option<Obj>) {
    method(this, event, |view, event| {
        let (p, mods, lines) = (view.point(event), event.mods(), event.scroll_lines());
        if lines == 0.0 {
            return;
        }
        view.with_ui(|shared, ui| ui.act(&*shared.controller, Act::Wheel { at: p, lines, mods }));
        view.wake_pacer();
    });
}

/// The face's keys, from macOS virtual key codes.
fn face_key(code: u16) -> Option<Key> {
    Some(match code {
        123 => Key::Left,
        124 => Key::Right,
        125 => Key::Down,
        126 => Key::Up,
        115 => Key::Home,
        119 => Key::End,
        53 => Key::Escape,
        _ => return None,
    })
}

extern "C" fn key_down(this: Obj, _cmd: Sel, event: Option<Obj>) {
    method(this, event, |view, event| {
        let (code, mods) = (event.key_code(), event.mods());
        // The focused control takes the keys it uses (arrows, Home, End,
        // Escape); a stand-alone window's handler, the rest. `None`: the
        // key belongs to the host.
        let handled = view.with_ui(|shared, ui| {
            if let Some(key) = face_key(code) {
                if ui.act(&*shared.controller, Act::Key { key, mods }) {
                    return Some((ui.runtime.size(), false));
                }
            }
            let on_key = ui.on_key.as_mut()?;
            let face = on_key(code);
            let replaced = face.is_some();
            if let Some(face) = face {
                ui.blitter.clear_image();
                ui.canvas_scale_bits = 0;
                ui.runtime = Runtime::new(face, &crate::text::SystemFonts);
                ui.opened = Instant::now();
            }
            Some((ui.runtime.size(), replaced))
        });
        match handled {
            Some(Some((size, replaced))) => {
                if replaced {
                    view.resize(size);
                    view.redraw();
                }
                view.wake_pacer();
            }
            _ => {
                let next: Option<Obj> = view.send(sel!(c"nextResponder"), ());
                if let Some(next) = next {
                    // SAFETY: forwarding the live NSEvent to nextResponder on main thread.
                    unsafe { send::<_, ()>(next, sel!(c"keyDown:"), (event.0,)) };
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_core::params::{AnyParam, ParamId};
    use stave_core::units::Normalized;
    use stave_core::TapId;

    struct Blank;
    impl stave_face::Part for Blank {}

    struct Inert;
    impl Controller for Inert {
        fn param(&self, _: ParamId) -> Option<&dyn AnyParam> {
            None
        }
        fn begin(&self, _: ParamId) {}
        fn set(&self, _: ParamId, _: Normalized) {}
        fn end(&self, _: ParamId) {}
        fn tap(&self, _: TapId) -> f64 {
            0.0
        }
    }

    /// A5: AppKit is main-thread only, and a host that attaches the
    /// editor from another thread gets a refusal — not a panic, which
    /// the wrapper's panic latch would turn into a silenced audio
    /// instance. (libtest runs tests off the main thread.)
    #[test]
    fn attaching_off_the_main_thread_is_refused_not_a_panic() {
        assert!(
            MainThread::new().is_none(),
            "libtest runs this off the main thread"
        );
        let face = Face::new(
            stave_face::Theme::graphite(),
            stave_face::leaf(Blank, 10.0, 10.0),
        );
        let mut view = FaceView::new(face, Box::new(Inert));
        let parent = core::ptr::NonNull::<c_void>::dangling().as_ptr();
        // SAFETY: refused before `parent` is used.
        let attached = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| unsafe {
            view.attach(parent)
        }));
        assert_eq!(
            attached.ok(),
            Some(Err(AttachError::NotMainThread)),
            "refused, not a panic"
        );
        assert!(view.ns_view().is_none(), "nothing is shown");
        // SAFETY: a null parent is allowed.
        assert_eq!(unsafe { view.attach(core::ptr::null_mut()) }, Ok(()));
    }
}
