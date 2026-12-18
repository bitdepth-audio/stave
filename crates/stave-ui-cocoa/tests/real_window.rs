//! The face in a real (offscreen) AppKit window, driven by real NSEvents
//! (ledger U8): the view's coordinate mapping — the y-flip from AppKit's
//! y-up window to the face's y-down points, the wheel's units, the
//! modifier bits, the click count — is tested, not assumed. The same
//! laws the headless driver checks hold through the platform.
//!
//! AppKit is main-thread only, so this file is its own harness (it
//! answers libtest's `--list` so cargo-nextest runs it too).

#[cfg(target_os = "macos")]
mod real {
    use std::sync::Arc;

    use stave_core::params::{AnyParam, BoolParam, FloatParam, ParamId, Params, Range};
    use stave_core::{GestureSink, PluginController, Telemetry};
    use stave_face::prelude::*;
    use stave_face::{Mods, Runtime};
    use stave_ui_cocoa::synthetic::{Mouse, OffscreenWindow};
    use stave_ui_cocoa::FaceView;

    struct Table {
        knob: FloatParam,
        foot: BoolParam,
    }

    impl Params for Table {
        fn count(&self) -> usize {
            2
        }
        fn by_index(&self, i: usize) -> Option<&dyn AnyParam> {
            [&self.knob as &dyn AnyParam, &self.foot].get(i).copied()
        }
    }

    struct Nowhere;
    impl GestureSink for Nowhere {
        fn begin(&self, _: ParamId) {}
        fn perform(&self, _: ParamId, _: f64) {}
        fn end(&self, _: ParamId) {}
    }

    /// A knob at the top, a footswitch below it: a y-flip sends a press
    /// at one to the other.
    fn face(t: &Table) -> Face {
        Face::new(
            Theme::graphite(),
            column(vec![
                Knob::new(t.knob.bind()).node(),
                Footswitch::new(t.foot.bind()).node(),
            ])
            .gap(24.0),
        )
    }

    struct Rig {
        window: OffscreenWindow,
        knob: (f64, f64),
        foot: (f64, f64),
        h: f64,
    }

    impl Rig {
        fn new() -> Rig {
            let table = Arc::new(Table {
                knob: FloatParam::new(ParamId(1), "Knob", Range::linear(0.0, 1.0)).default(0.5),
                foot: BoolParam::new(ParamId(2), "Foot", false),
            });
            // Where the parts are, from the headless runtime (face
            // points, y down).
            let rt = Runtime::new(face(&table), &stave_ui_cocoa::text::SystemFonts);
            let probe = PluginController::new(
                table.clone(),
                Telemetry::new(),
                Vec::new().into(),
                Box::new(Nowhere),
            );
            let at = |id| {
                let c = rt.grabs(&probe, PartId::Param(ParamId(id)))[0]
                    .area
                    .centre();
                (c.x, c.y)
            };
            let (knob, foot, h) = (at(1), at(2), rt.size().1);
            let controller = PluginController::new(
                table.clone(),
                Telemetry::new(),
                Vec::new().into(),
                Box::new(Nowhere),
            );
            let window = OffscreenWindow::new(FaceView::new(face(&table), Box::new(controller)));
            Rig {
                window,
                knob,
                foot,
                h,
            }
        }
        /// A face point (y down) as AppKit's window point (y up).
        fn window_point(&self, (x, y): (f64, f64)) -> (f64, f64) {
            (x, self.h - y)
        }
        fn value(&self, id: u32) -> f64 {
            self.window.view().controller().normalized(ParamId(id))
        }
        fn mouse(&self, kind: Mouse, face_point: (f64, f64), mods: Mods, clicks: i64) {
            self.window
                .mouse(kind, self.window_point(face_point), mods, clicks);
        }
    }

    pub fn a_click_lands_on_the_part_under_it() {
        let r = Rig::new();
        r.mouse(Mouse::Down, r.foot, Mods::default(), 1);
        r.mouse(Mouse::Up, r.foot, Mods::default(), 1);
        assert_eq!(
            r.value(2),
            1.0,
            "the footswitch, not what a flipped y would hit"
        );
        assert_eq!(r.value(1), 0.5, "the knob is untouched");
    }

    pub fn dragging_up_on_screen_raises_the_knob() {
        let r = Rig::new();
        let (x, y) = r.knob;
        r.mouse(Mouse::Down, r.knob, Mods::default(), 1);
        r.mouse(Mouse::Dragged, (x, y - 55.0), Mods::default(), 1);
        r.mouse(Mouse::Up, (x, y - 55.0), Mods::default(), 1);
        assert!(
            (r.value(1) - 0.75).abs() < 1e-9,
            "55 pt up of 220 travel from 0.5: {}",
            r.value(1)
        );
    }

    pub fn shift_is_fine_and_option_resets() {
        let r = Rig::new();
        let (x, y) = r.knob;
        let fine = Mods {
            fine: true,
            ..Mods::default()
        };
        r.mouse(Mouse::Down, r.knob, fine, 1);
        r.mouse(Mouse::Dragged, (x, y - 55.0), fine, 1);
        r.mouse(Mouse::Up, (x, y - 55.0), fine, 1);
        assert!(
            (r.value(1) - 0.525).abs() < 1e-9,
            "Shift is ten times finer: {}",
            r.value(1)
        );
        r.mouse(
            Mouse::Down,
            r.knob,
            Mods {
                reset: true,
                ..Mods::default()
            },
            1,
        );
        r.mouse(Mouse::Up, r.knob, Mods::default(), 1);
        assert_eq!(r.value(1), 0.5, "Option-click resets");
    }

    pub fn a_double_click_resets() {
        let r = Rig::new();
        let (x, y) = r.knob;
        r.mouse(Mouse::Down, r.knob, Mods::default(), 1);
        r.mouse(Mouse::Dragged, (x, y - 30.0), Mods::default(), 1);
        r.mouse(Mouse::Up, (x, y - 30.0), Mods::default(), 1);
        assert_ne!(r.value(1), 0.5);
        r.mouse(Mouse::Down, r.knob, Mods::default(), 2);
        r.mouse(Mouse::Up, r.knob, Mods::default(), 2);
        assert_eq!(r.value(1), 0.5, "AppKit's click count of 2 resets");
    }

    pub fn a_wheel_notch_up_nudges_the_knob_up() {
        let r = Rig::new();
        r.window.wheel(r.window_point(r.knob), 3);
        assert!(
            (r.value(1) - 0.53).abs() < 1e-9,
            "three line notches up: {}",
            r.value(1)
        );
        r.window.wheel(r.window_point(r.foot), 3);
        assert!(
            (r.value(1) - 0.53).abs() < 1e-9,
            "the wheel over another part leaves the knob"
        );
    }

    /// A session in the real window, recorded by the view, replays
    /// headless to the same values (ledger U9).
    pub fn a_recorded_session_replays_to_the_same_values() {
        let path =
            std::env::temp_dir().join(format!("stave-face-trace-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::env::set_var("STAVE_FACE_TRACE", &path);
        let r = Rig::new();
        std::env::remove_var("STAVE_FACE_TRACE");
        let (x, y) = r.knob;
        r.mouse(Mouse::Moved, r.knob, Mods::default(), 0);
        r.mouse(Mouse::Down, r.knob, Mods::default(), 1);
        r.mouse(Mouse::Dragged, (x + 3.0, y - 41.0), Mods::default(), 1);
        r.mouse(Mouse::Up, (x + 3.0, y - 41.0), Mods::default(), 1);
        r.window.wheel(r.window_point(r.knob), -2);
        r.mouse(Mouse::Down, r.foot, Mods::default(), 1);
        r.mouse(Mouse::Up, r.foot, Mods::default(), 1);
        let (knob, foot) = (r.value(1), r.value(2));
        assert!(
            knob != 0.5 && foot == 1.0,
            "the session moved things: {knob} {foot}"
        );
        drop(r);
        let text = std::fs::read_to_string(&path).expect("the view wrote a trace");
        let _ = std::fs::remove_file(&path);
        let trace: stave_face::Trace = text.parse().expect("the trace reads back");
        assert!(trace.0.len() >= 8, "every event recorded:\n{text}");
        let table = Arc::new(Table {
            knob: FloatParam::new(ParamId(1), "Knob", Range::linear(0.0, 1.0)).default(0.5),
            foot: BoolParam::new(ParamId(2), "Foot", false),
        });
        let c = PluginController::new(
            table.clone(),
            Telemetry::new(),
            Vec::new().into(),
            Box::new(Nowhere),
        );
        let mut rt = Runtime::new(face(&table), &stave_ui_cocoa::text::SystemFonts);
        for act in &trace.0 {
            rt.apply(&c, act);
        }
        assert_eq!(
            (table.knob.normalized(), table.foot.normalized()),
            (knob, foot),
            "replayed:\n{text}"
        );
    }

    /// Set when the hosted face's controller (and so the face) is dropped.
    static HOSTED_DROPPED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    struct Watched;
    impl GestureSink for Watched {
        fn begin(&self, _: ParamId) {}
        fn perform(&self, _: ParamId, _: f64) {}
        fn end(&self, _: ParamId) {}
    }
    impl Drop for Watched {
        fn drop(&mut self) {
            HOSTED_DROPPED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn hosted_face(_unit: *mut core::ffi::c_void) -> Option<FaceView> {
        let table = Arc::new(Table {
            knob: FloatParam::new(ParamId(1), "Knob", Range::linear(0.0, 1.0)).default(0.5),
            foot: BoolParam::new(ParamId(2), "Foot", false),
        });
        let controller = PluginController::new(
            table.clone(),
            Telemetry::new(),
            Vec::new().into(),
            Box::new(Watched),
        );
        Some(FaceView::new(face(&table), Box::new(controller)))
    }

    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const core::ffi::c_char) -> *mut core::ffi::c_void;
        fn sel_registerName(name: *const core::ffi::c_char) -> *mut core::ffi::c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut core::ffi::c_void;
        fn objc_autoreleasePoolPop(pool: *mut core::ffi::c_void);
    }

    /// `#[repr(C)]` `NSSize`/`NSRect`.
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq)]
    struct Size(f64, f64);
    #[repr(C)]
    #[derive(Copy, Clone, Debug, PartialEq)]
    struct Rect(f64, f64, f64, f64);

    /// An Audio Unit host's way to the face: the view-factory class by
    /// the name `view_factory` gave, instantiated, asked for a view; the
    /// view has the face's size, holds the face, and drops it when the
    /// host lets the view go.
    pub fn a_hosted_view_holds_its_face_until_the_host_lets_go() {
        type Id = *mut core::ffi::c_void;
        let found = stave_ui_cocoa::view_factory(hosted_face);
        let name = found.class;
        assert!(std::path::Path::new(found.bundle).exists(), "{found:?}");
        // SAFETY: Objective-C runtime calls with the C signatures of the
        // messages sent (`new`, the factory's own method, `frame`,
        // `subviews`/`count`), on the main thread (this harness).
        unsafe {
            let send0: unsafe extern "C" fn(Id, Id) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let make: unsafe extern "C" fn(Id, Id, Id, Size) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            #[cfg(target_arch = "aarch64")]
            let frame: unsafe extern "C" fn(Id, Id) -> Rect =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let count: unsafe extern "C" fn(Id, Id) -> usize =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let class = objc_getClass(name.as_ptr());
            assert!(!class.is_null(), "{name:?} is registered");
            let factory = send0(class, sel_registerName(c"new".as_ptr()));
            let pool = objc_autoreleasePoolPush();
            let view = make(
                factory,
                sel_registerName(c"uiViewForAudioUnit:withSize:".as_ptr()),
                core::ptr::null_mut(),
                Size(0.0, 0.0),
            );
            assert!(!view.is_null(), "a view for the host");
            #[cfg(target_arch = "aarch64")]
            {
                let r = frame(view, sel_registerName(c"frame".as_ptr()));
                let rt = Runtime::new(
                    face(&Table {
                        knob: FloatParam::new(ParamId(1), "Knob", Range::linear(0.0, 1.0)),
                        foot: BoolParam::new(ParamId(2), "Foot", false),
                    }),
                    &stave_ui_cocoa::text::SystemFonts,
                );
                assert_eq!((r.2, r.3), rt.size(), "the face's own size");
            }
            let subviews = send0(view, sel_registerName(c"subviews".as_ptr()));
            assert_eq!(
                count(subviews, sel_registerName(c"count".as_ptr())),
                1,
                "the face is inside"
            );
            assert!(!HOSTED_DROPPED.load(std::sync::atomic::Ordering::SeqCst));
            // The host never retained it: draining the pool lets it go.
            objc_autoreleasePoolPop(pool);
            assert!(
                HOSTED_DROPPED.load(std::sync::atomic::Ordering::SeqCst),
                "the face went with its view"
            );
            send0(factory, sel_registerName(c"release".as_ptr()));
        }
    }

    /// The view's snapshot is the face drawn offscreen at the asked
    /// scale (what `STAVE_FACE_SNAPSHOT` and stave-play's editor
    /// screenshots write), not a capture of the screen.
    pub fn a_snapshot_is_the_face_at_its_scale() {
        let r = Rig::new();
        let png = r.window.view().snapshot(2.0);
        assert_eq!(&png[1..4], b"PNG");
        let (w, h) = r.window.view().size();
        let size = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as f64;
        assert_eq!((size(16), size(20)), ((w * 2.0).round(), (h * 2.0).round()));
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRunLoopRunInMode(
            mode: *const core::ffi::c_void,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
        static kCFRunLoopDefaultMode: *const core::ffi::c_void;
    }

    struct LivePart;
    impl stave_face::Part for LivePart {
        fn animating(&self, _f: &Frame<'_>) -> bool {
            true
        }
        fn paint(&self, r: stave_ui::layout::Rect, f: &Frame<'_>, scene: &mut Scene) {
            let w = (0.2 + 0.6 * (f.time * 5.0).sin().abs()) * r.w;
            scene.solid(
                Path::rect(pt(r.x, r.y), w, r.h),
                Color::rgba(0.9, 0.55, 0.2, 0.8),
            );
        }
    }

    fn pump_run_loop(duration: std::time::Duration) {
        let deadline = std::time::Instant::now() + duration;
        while std::time::Instant::now() < deadline {
            let rem = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_secs_f64()
                .min(0.010);
            if rem <= 0.0 {
                break;
            }
            // SAFETY: running the main thread's CFRunLoop in default mode.
            unsafe {
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, rem, 0);
            }
        }
    }

    /// A wide animated face mounted inside a narrower clipping container
    /// (as in Bloom's scrolling device dock, where AppKit clips `dirty` to
    /// `visibleRect < bounds`) never self-invalidates in `drawRect:`,
    /// paces live animation to 30 Hz, and stops painting completely when
    /// hidden or when its window is ordered out / occluded.
    pub fn clipped_live_face_paces_to_vsync_and_stops_when_hidden_or_occluded() {
        type Id = *mut core::ffi::c_void;
        let table = Arc::new(Table {
            knob: FloatParam::new(ParamId(1), "Knob", Range::linear(0.0, 1.0)).default(0.5),
            foot: BoolParam::new(ParamId(2), "Foot", false),
        });
        let controller = PluginController::new(
            table.clone(),
            Telemetry::new(),
            Vec::new().into(),
            Box::new(Nowhere),
        );
        let live_face = Face::new(
            Theme::graphite(),
            row(vec![
                Knob::new(table.knob.bind()).node(),
                stave_face::leaf(LivePart, 900.0, 220.0),
            ])
            .gap(16.0),
        );
        let mut view = FaceView::new(live_face, Box::new(controller));

        // SAFETY: creating a real borderless AppKit window and a narrow
        // 320×200 clipping container on the main thread, then ordering out
        // and closing at the end of the test.
        unsafe {
            let send0: unsafe extern "C" fn(Id, Id) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send1: unsafe extern "C" fn(Id, Id, Id) =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_bool: unsafe extern "C" fn(Id, Id, bool) =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_u64: unsafe extern "C" fn(Id, Id) -> u64 =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let init_win: unsafe extern "C" fn(Id, Id, Rect, u64, u64, bool) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let init_view: unsafe extern "C" fn(Id, Id, Rect) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());

            let _ = send0(
                objc_getClass(c"NSApplication".as_ptr()),
                sel_registerName(c"sharedApplication".as_ptr()),
            );
            let win_raw = send0(
                objc_getClass(c"NSWindow".as_ptr()),
                sel_registerName(c"alloc".as_ptr()),
            );
            let window = init_win(
                win_raw,
                sel_registerName(c"initWithContentRect:styleMask:backing:defer:".as_ptr()),
                Rect(40.0, 40.0, 320.0, 200.0),
                0,
                2,
                false,
            );
            assert!(!window.is_null());
            send_bool(
                window,
                sel_registerName(c"setReleasedWhenClosed:".as_ptr()),
                false,
            );
            // Make transparent so ordering front in local/CI sessions does
            // not flash on screen while still receiving WindowServer vsync
            // & occlusion state when a GUI session is active.
            let set_alpha: unsafe extern "C" fn(Id, Id, f64) =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            set_alpha(window, sel_registerName(c"setAlphaValue:".as_ptr()), 0.01);

            let content = send0(window, sel_registerName(c"contentView".as_ptr()));
            let clip_raw = send0(
                objc_getClass(c"NSView".as_ptr()),
                sel_registerName(c"alloc".as_ptr()),
            );
            let clip = init_view(
                clip_raw,
                sel_registerName(c"initWithFrame:".as_ptr()),
                Rect(0.0, 0.0, 320.0, 200.0),
            );
            send_bool(clip, sel_registerName(c"setWantsLayer:".as_ptr()), true);
            send1(content, sel_registerName(c"addSubview:".as_ptr()), clip);
            view.attach(clip).expect("attaches to clipping container");

            // While never ordered on screen (occluded), AppKit may run its
            // one initial display pass; after that, pumping the run loop
            // must produce no further paints (no self-invalidation spin).
            pump_run_loop(std::time::Duration::from_millis(60));
            let initial = view.paint_count();
            assert!(
                initial <= 1,
                "at most AppKit's initial display pass, got {initial}"
            );
            pump_run_loop(std::time::Duration::from_millis(200));
            assert_eq!(
                view.paint_count(),
                initial,
                "an offscreen/occluded window must not spin or paint"
            );

            // Order on screen; if a visible GUI session is present, verify
            // 30 Hz live cap + immediate stop on hide and orderOut.
            send1(
                window,
                sel_registerName(c"orderFrontRegardless".as_ptr()),
                core::ptr::null_mut(),
            );
            pump_run_loop(std::time::Duration::from_millis(50));
            let occ = send_u64(window, sel_registerName(c"occlusionState".as_ptr()));
            if occ & (1 << 1) != 0 {
                let before = view.paint_count();
                pump_run_loop(std::time::Duration::from_millis(350));
                let delta = view.paint_count() - before;
                // 350 ms at 30 Hz = ~10-11 paints (never 60-500 uncapped paints!).
                assert!(
                    (4..=16).contains(&delta),
                    "clipped animated face should paint at ~30 Hz (4..=16 in 350 ms), got {delta}"
                );

                // Hide the clipping container (as when switching Bloom's dock
                // away from Devices): paints must stop completely.
                send_bool(clip, sel_registerName(c"setHidden:".as_ptr()), true);
                pump_run_loop(std::time::Duration::from_millis(30));
                let hidden_base = view.paint_count();
                pump_run_loop(std::time::Duration::from_millis(180));
                assert_eq!(
                    view.paint_count(),
                    hidden_base,
                    "hidden container must do 0 paints"
                );

                // Unhide, then order window out (occluded): 0 paints again.
                send_bool(clip, sel_registerName(c"setHidden:".as_ptr()), false);
                send1(
                    window,
                    sel_registerName(c"orderOut:".as_ptr()),
                    core::ptr::null_mut(),
                );
                pump_run_loop(std::time::Duration::from_millis(30));
                let occluded_base = view.paint_count();
                pump_run_loop(std::time::Duration::from_millis(180));
                assert_eq!(
                    view.paint_count(),
                    occluded_base,
                    "occluded window must do 0 paints"
                );
            }

            view.detach();
            let _ = send0(clip, sel_registerName(c"release".as_ptr()));
            let _ = send0(window, sel_registerName(c"close".as_ptr()));
            let _ = send0(window, sel_registerName(c"release".as_ptr()));
        }
    }

    /// A face whose every paint burns `SLOW_MS` of main-thread time and
    /// that always animates: the worst kind of guest editor.
    struct SlowPart;
    const SLOW_MS: u64 = 4;
    impl stave_face::Part for SlowPart {
        fn animating(&self, _f: &Frame<'_>) -> bool {
            true
        }
        fn paint(&self, r: stave_ui::layout::Rect, f: &Frame<'_>, scene: &mut Scene) {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(SLOW_MS);
            while std::time::Instant::now() < until {
                std::hint::spin_loop();
            }
            let w = (0.2 + 0.6 * (f.time * 3.0).sin().abs()) * r.w;
            scene.solid(
                Path::rect(pt(r.x, r.y), w, r.h),
                Color::rgba(0.3, 0.7, 0.9, 0.8),
            );
        }
    }

    static TICKS: std::sync::Mutex<Vec<f64>> = std::sync::Mutex::new(Vec::new());

    extern "C" fn host_tick(_timer: *mut core::ffi::c_void, _info: *mut core::ffi::c_void) {
        // SAFETY: a plain clock read.
        let now = unsafe { CFAbsoluteTimeGetCurrent() };
        TICKS.lock().unwrap().push(now);
    }

    #[repr(C)]
    struct TimerContext {
        version: isize,
        info: *mut core::ffi::c_void,
        retain: *const core::ffi::c_void,
        release: *const core::ffi::c_void,
        copy_description: *const core::ffi::c_void,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFAbsoluteTimeGetCurrent() -> f64;
        fn CFRunLoopGetCurrent() -> *mut core::ffi::c_void;
        fn CFRunLoopTimerCreate(
            allocator: *const core::ffi::c_void,
            fire_date: f64,
            interval: f64,
            flags: u64,
            order: isize,
            callout: extern "C" fn(*mut core::ffi::c_void, *mut core::ffi::c_void),
            context: *mut TimerContext,
        ) -> *mut core::ffi::c_void;
        fn CFRunLoopAddTimer(
            rl: *mut core::ffi::c_void,
            timer: *mut core::ffi::c_void,
            mode: *const core::ffi::c_void,
        );
        fn CFRunLoopTimerInvalidate(timer: *mut core::ffi::c_void);
        fn CFRelease(cf: *mut core::ffi::c_void);
    }

    /// N deliberately slow, always-animating faces open side by side (as
    /// in Bloom's device dock): the host's own 60 Hz work on the same run
    /// loop (its frames, input, meters) keeps its pace, because each face
    /// paints at most at its live rate (30 Hz), once per vsync, and never
    /// re-arms itself from inside a paint. Hiding them all brings their
    /// cost to nothing.
    pub fn slow_faces_never_starve_the_hosts_run_loop() {
        type Id = *mut core::ffi::c_void;
        const N: usize = 4;
        let mut views: Vec<FaceView> = (0..N)
            .map(|_| {
                let table = Arc::new(Table {
                    knob: FloatParam::new(ParamId(1), "Knob", Range::linear(0.0, 1.0)),
                    foot: BoolParam::new(ParamId(2), "Foot", false),
                });
                let controller = PluginController::new(
                    table,
                    Telemetry::new(),
                    Vec::new().into(),
                    Box::new(Nowhere),
                );
                FaceView::new(
                    Face::new(Theme::graphite(), stave_face::leaf(SlowPart, 200.0, 120.0)),
                    Box::new(controller),
                )
            })
            .collect();
        // SAFETY: a real borderless window with one container view per
        // face, on the main thread; closed at the end.
        unsafe {
            let send0: unsafe extern "C" fn(Id, Id) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send1: unsafe extern "C" fn(Id, Id, Id) =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_bool: unsafe extern "C" fn(Id, Id, bool) =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_u64: unsafe extern "C" fn(Id, Id) -> u64 =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let set_alpha: unsafe extern "C" fn(Id, Id, f64) =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let init_win: unsafe extern "C" fn(Id, Id, Rect, u64, u64, bool) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let init_view: unsafe extern "C" fn(Id, Id, Rect) -> Id =
                core::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let sel = |s: &core::ffi::CStr| sel_registerName(s.as_ptr());
            let _ = send0(
                objc_getClass(c"NSApplication".as_ptr()),
                sel(c"sharedApplication"),
            );
            let window = init_win(
                send0(objc_getClass(c"NSWindow".as_ptr()), sel(c"alloc")),
                sel(c"initWithContentRect:styleMask:backing:defer:"),
                Rect(60.0, 60.0, 220.0 * N as f64, 140.0),
                0,
                2,
                false,
            );
            send_bool(window, sel(c"setReleasedWhenClosed:"), false);
            set_alpha(window, sel(c"setAlphaValue:"), 0.01);
            let content = send0(window, sel(c"contentView"));
            let mut boxes = Vec::new();
            for (i, v) in views.iter_mut().enumerate() {
                let b = init_view(
                    send0(objc_getClass(c"NSView".as_ptr()), sel(c"alloc")),
                    sel(c"initWithFrame:"),
                    Rect(220.0 * i as f64, 10.0, 210.0, 125.0),
                );
                send1(content, sel(c"addSubview:"), b);
                v.attach(b).expect("a slow face attaches");
                boxes.push(b);
            }
            send1(window, sel(c"orderFrontRegardless"), core::ptr::null_mut());
            pump_run_loop(std::time::Duration::from_millis(100));
            let seen = send_u64(window, sel(c"occlusionState")) & (1 << 1) != 0;
            if seen {
                // The host's own 60 Hz work for one second: how many of its
                // ticks ran, the 95th-percentile and worst gap between
                // them, and how many times the faces painted meanwhile.
                let measure = |views: &[FaceView]| {
                    TICKS.lock().unwrap().clear();
                    let mut ctx = TimerContext {
                        version: 0,
                        info: core::ptr::null_mut(),
                        retain: core::ptr::null(),
                        release: core::ptr::null(),
                        copy_description: core::ptr::null(),
                    };
                    let timer = CFRunLoopTimerCreate(
                        core::ptr::null(),
                        CFAbsoluteTimeGetCurrent() + 1.0 / 60.0,
                        1.0 / 60.0,
                        0,
                        0,
                        host_tick,
                        &mut ctx,
                    );
                    CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopDefaultMode);
                    let before: u64 = views.iter().map(FaceView::paint_count).sum();
                    pump_run_loop(std::time::Duration::from_millis(1000));
                    let paints = views.iter().map(FaceView::paint_count).sum::<u64>() - before;
                    CFRunLoopTimerInvalidate(timer);
                    CFRelease(timer);
                    let ticks = std::mem::take(&mut *TICKS.lock().unwrap());
                    let mut gaps: Vec<f64> =
                        ticks.windows(2).map(|w| (w[1] - w[0]) * 1000.0).collect();
                    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let worst = gaps.last().copied().unwrap_or(f64::INFINITY);
                    let p95 = gaps
                        .get(((gaps.len() as f64) * 0.95) as usize)
                        .copied()
                        .unwrap_or(worst);
                    (ticks.len(), p95, worst, paints)
                };
                // Baseline: the same loop with every face hidden (the
                // harness's own pumping costs the timer some ticks).
                for b in &boxes {
                    send_bool(*b, sel(c"setHidden:"), true);
                }
                pump_run_loop(std::time::Duration::from_millis(40));
                let (base_ticks, base_p95, base_worst, base_paints) = measure(&views);
                for b in &boxes {
                    send_bool(*b, sel(c"setHidden:"), false);
                }
                pump_run_loop(std::time::Duration::from_millis(60));
                let (ticks, p95, worst, paints) = measure(&views);
                println!(
                    "  hidden: {base_paints} paints, host ticks {base_ticks} (p95 {base_p95:.1} ms, worst {base_worst:.1} ms)"
                );
                println!(
                    "  {N} slow faces shown: {paints} paints in 1 s, host ticks {ticks} (p95 {p95:.1} ms, worst {worst:.1} ms)"
                );
                assert_eq!(base_paints, 0, "hidden slow faces painted");
                // Each face at most ~30 Hz (never back to back).
                assert!(
                    paints <= (N as u64) * 40,
                    "{N} faces painted {paints} times in 1 s (want <= {} at 30 Hz)",
                    N * 40
                );
                // The host keeps its pace: no fewer than 80 % of its ticks
                // with the faces hidden, and never held back much past one
                // vsync where every face paints at once.
                let burst = (N as u64 * SLOW_MS) as f64;
                assert!(
                    ticks as f64 >= 0.8 * base_ticks as f64,
                    "the host ran {ticks} ticks with the faces shown, {base_ticks} with them hidden"
                );
                assert!(
                    worst <= base_worst.max(1000.0 / 60.0) + burst + 8.0,
                    "the host was held back {worst:.1} ms (hidden: {base_worst:.1} ms)"
                );
            } else {
                println!("  no visible desktop: the slow-face pacing is not checked");
            }
            for v in &mut views {
                v.detach();
            }
            for b in boxes {
                let _ = send0(b, sel(c"release"));
            }
            let _ = send0(window, sel(c"close"));
            let _ = send0(window, sel(c"release"));
        }
    }

    pub const TESTS: &[(&str, fn())] = &[
        (
            "slow_faces_never_starve_the_hosts_run_loop",
            slow_faces_never_starve_the_hosts_run_loop,
        ),
        (
            "a_hosted_view_holds_its_face_until_the_host_lets_go",
            a_hosted_view_holds_its_face_until_the_host_lets_go,
        ),
        (
            "a_snapshot_is_the_face_at_its_scale",
            a_snapshot_is_the_face_at_its_scale,
        ),
        (
            "a_recorded_session_replays_to_the_same_values",
            a_recorded_session_replays_to_the_same_values,
        ),
        (
            "a_click_lands_on_the_part_under_it",
            a_click_lands_on_the_part_under_it,
        ),
        (
            "dragging_up_on_screen_raises_the_knob",
            dragging_up_on_screen_raises_the_knob,
        ),
        (
            "shift_is_fine_and_option_resets",
            shift_is_fine_and_option_resets,
        ),
        ("a_double_click_resets", a_double_click_resets),
        (
            "a_wheel_notch_up_nudges_the_knob_up",
            a_wheel_notch_up_nudges_the_knob_up,
        ),
        (
            "clipped_live_face_paces_to_vsync_and_stops_when_hidden_or_occluded",
            clipped_live_face_paces_to_vsync_and_stops_when_hidden_or_occluded,
        ),
    ];
}

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    if flag("--list") {
        if !flag("--ignored") {
            for (name, _) in real::TESTS {
                println!("{name}: test");
            }
        }
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let exact = flag("--exact");
    let chosen = real::TESTS.iter().filter(|(name, _)| {
        filters.is_empty()
            || filters.iter().any(|f| {
                if exact {
                    name == f
                } else {
                    name.contains(f.as_str())
                }
            })
    });
    let mut failed = 0;
    let mut ran = 0;
    for (name, test) in chosen {
        ran += 1;
        match std::panic::catch_unwind(test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    println!(
        "\ntest result: {}. {} passed; {failed} failed",
        if failed == 0 { "ok" } else { "FAILED" },
        ran - failed
    );
    if failed > 0 {
        std::process::exit(101);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
