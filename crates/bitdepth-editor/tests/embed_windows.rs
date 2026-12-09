//! A real plugin's editor in a real Win32 window: the Tilt example's
//! library (built beside this test), hosted as a VST3 and as a CLAP
//! through stave-host's split `Controller`, as an app would, and
//! embedded under a parent window this test makes. Nothing here needs a
//! visible desktop: every claim is read back from the window tree, the
//! message queue and the plugin's own drawing (`WM_PRINTCLIENT`), so it
//! holds in a session nobody is logged in to.
//!
//! Each editor must: report a size; sit as a child window of that size
//! under the parent; be cut to a clip rect; draw smaller when placed
//! smaller, where the plugin takes a scale from its host; live on the
//! thread's message pump (its repaint timer fires, and a parameter the
//! host changes is repainted); hide; and leave no window behind when
//! closed, once or twenty times.

#![cfg(windows)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::time::{Duration, Instant};

use bitdepth_editor::{Editor, EditorError, Rect};
use stave_host::config::HostConfig;
use stave_host::opened::Opened;
use stave_host::realtime::{Block, Controller, EditorOwner, Processor};
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, MapWindowPoints, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumChildWindows, EnumThreadWindows,
    GetClientRect, GetParent, GetWindow, GetWindowLongW, IsWindow, IsWindowVisible, PeekMessageW,
    SendMessageW, SetWindowPos, TranslateMessage, GWL_STYLE, GW_CHILD, MSG, PM_REMOVE, PRF_CLIENT,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WM_PAINT, WM_PRINTCLIENT,
    WM_TIMER, WS_CLIPCHILDREN, WS_POPUP, WS_VISIBLE,
};

/// The parent's client area, device pixels.
const PARENT: (i32, i32) = (1000, 800);

/// Which of Tilt's two formats a test hosts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Vst3,
    Clap,
}

/// The Tilt plugin's library, built beside this test (a dev-dependency).
fn tilt_library() -> PathBuf {
    let deps = std::env::current_exe().unwrap();
    let lib = deps.parent().unwrap().join("stave_tilt_vst3.dll");
    assert!(lib.is_file(), "no plugin library at {}", lib.display());
    lib
}

/// Tilt installed in a scratch folder the way Windows hosts find each
/// format: a VST3 bundle, a `.clap` file.
fn install(format: Format, name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("editor-embed-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (plugin, binary) = match format {
        Format::Vst3 => {
            let arch = match std::env::consts::ARCH {
                "aarch64" => "arm64",
                arch => arch,
            };
            let bundle = root.join("StaveTilt.vst3");
            let binary = bundle
                .join("Contents")
                .join(format!("{arch}-win"))
                .join("StaveTilt.vst3");
            (bundle, binary)
        }
        Format::Clap => (root.join("StaveTilt.clap"), root.join("StaveTilt.clap")),
    };
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::copy(tilt_library(), &binary).unwrap();
    plugin
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A borderless, shown top-level window of [`PARENT`]'s size: what an
/// app's window is to an editor. Destroyed when dropped.
struct Parent(HWND);

impl Parent {
    fn new() -> Parent {
        // SAFETY: a system class, no parent, no menu, no creation data.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                ptr::null(),
                WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
                0,
                0,
                PARENT.0,
                PARENT.1,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(
            !hwnd.is_null(),
            "this session cannot create a window: {}",
            std::io::Error::last_os_error()
        );
        // Shown by position: a process's first window otherwise takes
        // its launcher's show command (hidden, under a service or SSH).
        // SAFETY: our live window, on its thread.
        unsafe {
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
        Parent(hwnd)
    }

    /// Device pixels per point, as an app at the display's scale draws.
    fn scale(&self) -> f64 {
        // SAFETY: our live window.
        match unsafe { GetDpiForWindow(self.0) } {
            0 => 1.0,
            dpi => f64::from(dpi) / 96.0,
        }
    }

    /// The client area's height in points: what an app hands `place`.
    fn height(&self) -> f64 {
        f64::from(PARENT.1) / self.scale()
    }

    /// Whether the session has a desktop that shows windows (a logged-in
    /// one): elsewhere (a service, SSH) nothing is ever visible on
    /// screen, so no window is ever asked to paint.
    fn on_a_desktop(&self) -> bool {
        // SAFETY: our live window.
        unsafe { IsWindowVisible(self.0) != 0 }
    }

    /// Every window under this one, at any depth.
    fn descendants(&self) -> Vec<HWND> {
        let mut found: Vec<HWND> = Vec::new();
        // SAFETY: our live window; `collect` gets the vector it expects.
        unsafe { EnumChildWindows(self.0, Some(collect), &raw mut found as LPARAM) };
        found
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        // SAFETY: our window, on its thread.
        unsafe { DestroyWindow(self.0) };
    }
}

unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> i32 {
    // SAFETY: `found` is the `Vec<HWND>` the enumerating call passed.
    unsafe { (*(found as *mut Vec<HWND>)).push(hwnd) };
    1
}

/// Every window this thread owns: the top-level ones and all under them.
fn thread_windows() -> usize {
    let mut top: Vec<HWND> = Vec::new();
    // SAFETY: this thread's id; `collect` gets the vector it expects.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(collect), &raw mut top as LPARAM) };
    let mut all = top.len();
    for hwnd in top {
        let mut under: Vec<HWND> = Vec::new();
        // SAFETY: a window just enumerated; as above.
        unsafe { EnumChildWindows(hwnd, Some(collect), &raw mut under as LPARAM) };
        all += under.len();
    }
    all
}

/// `window`'s client area in its parent's client coordinates: (x, y, w, h).
fn placed(window: HWND) -> (i32, i32, i32, i32) {
    let mut r = RECT::default();
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: a live window; out-params of ours.
    unsafe {
        GetClientRect(window, &mut r);
        MapWindowPoints(window, GetParent(window), &mut origin, 1);
    }
    (origin.x, origin.y, r.right, r.bottom)
}

fn only_child(window: HWND, what: &str) -> HWND {
    // SAFETY: a live window.
    let child = unsafe { GetWindow(window, GW_CHILD) };
    assert!(!child.is_null(), "no {what}");
    child
}

/// Whether `window` is shown in its parent (its own `WS_VISIBLE`; the
/// screen is not asked: a session without a desktop shows nothing).
fn shown(window: HWND) -> bool {
    // SAFETY: a window handle.
    unsafe { GetWindowLongW(window, GWL_STYLE) as u32 & WS_VISIBLE != 0 }
}

/// Dispatch this thread's queued messages until `done` says so about
/// one (before it is dispatched) or `limit` passes. Whether `done` did.
fn pump(limit: Duration, mut done: impl FnMut(&MSG) -> bool) -> bool {
    let began = Instant::now();
    loop {
        // SAFETY: a zeroed MSG is a valid out-param; this thread's queue.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                let stop = done(&msg);
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if stop {
                    return true;
                }
            }
        }
        if began.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What `window` draws into a bitmap of its client size (BGRX), without
/// a screen: the plugin's own answer to `WM_PRINTCLIENT`.
fn drawn(window: HWND) -> Vec<u8> {
    let (_, _, w, h) = placed(window);
    assert!(w > 0 && h > 0, "an empty window");
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = ptr::null_mut();
    // SAFETY: a memory DC and a DIB section of `w` × `h` × 4 bytes that
    // lives until `DeleteObject`; the pixels are copied out before.
    unsafe {
        let dc = CreateCompatibleDC(ptr::null_mut());
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        assert!(!bitmap.is_null() && !bits.is_null(), "no bitmap");
        let before = SelectObject(dc, bitmap);
        SendMessageW(window, WM_PRINTCLIENT, dc as usize, PRF_CLIENT as LPARAM);
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize).to_vec();
        SelectObject(dc, before);
        DeleteObject(bitmap);
        DeleteDC(dc);
        pixels
    }
}

/// Tilt, opened from its installed library and split as an engine does.
struct Hosted {
    processor: Box<dyn Processor>,
    controller: Controller,
}

impl Hosted {
    fn open(format: Format, name: &str) -> Hosted {
        let path = install(format, name);
        let opened = Opened::open(&path, HostConfig::default())
            .unwrap_or_else(|e| panic!("{} does not open: {e}", path.display()));
        let (processor, controller) = opened.split();
        Hosted {
            processor,
            controller,
        }
    }

    /// The plugin's editor under `parent`.
    fn editor(&self, parent: &Parent) -> Editor {
        let owner = self
            .controller
            .editor_owner()
            .expect("a format with editors");
        // SAFETY: the controller (and the instance it borrows from) and
        // the parent window outlive the editor: every test drops the
        // editor first; this is the thread that made the window.
        unsafe {
            match owner {
                EditorOwner::Vst3(owner) => Editor::open_vst3(owner, parent.0),
                EditorOwner::Clap(plugin) => Editor::open_clap(plugin, parent.0),
            }
        }
        .expect("the editor opens")
    }

    /// Set parameter `index` to `plain` the way an engine does: a change
    /// in the processor's next block, and the controller told.
    fn set(&mut self, index: u32, plain: f64) {
        let change = self
            .controller
            .change(0, index, plain)
            .expect("a writable parameter");
        let layout = self.processor.layout();
        let quiet = [0.0f32; 64];
        let ins: Vec<&[f32]> = (0..layout.inputs).map(|_| &quiet[..]).collect();
        let mut out = vec![[0.0f32; 64]; layout.outputs];
        let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
        self.processor
            .process(&ins, &mut outs, &Block::new(&[], &[change]));
        let normalized = self.controller.to_normalized(index, plain).unwrap();
        self.controller.sync(index, normalized);
    }
}

/// The three windows an open editor adds under the parent, outermost
/// first: the clip container, the host window, the plugin's own.
fn tree(parent: &Parent) -> (HWND, HWND, HWND) {
    let clip = only_child(parent.0, "clip container under the parent");
    let host = only_child(clip, "host window in the clip container");
    let plugin = only_child(host, "plugin window in the host window");
    assert_eq!(
        parent.descendants().len(),
        3,
        "an open editor is exactly three windows"
    );
    (clip, host, plugin)
}

fn px(points: f64, scale: f64) -> i32 {
    (points * scale).round() as i32
}

fn embeds(format: Format) {
    let parent = Parent::new();
    let (scale, height) = (parent.scale(), parent.height());
    let mut hosted = Hosted::open(format, "embeds");
    assert!(parent.descendants().is_empty());

    let editor = hosted.editor(&parent);
    let (w, h) = editor.size();
    assert!(w > 0.0 && h > 0.0, "preferred size {w} × {h}");
    let (clip, host, plugin) = tree(&parent);
    let natural = (px(w, scale), px(h, scale));
    println!("{format:?}: {w} × {h} points, {natural:?} pixels at {scale} px/pt");
    assert_eq!(
        (placed(plugin).2, placed(plugin).3),
        natural,
        "the plugin's window is the size the plugin reports"
    );
    assert_eq!(placed(plugin), placed(host), "the host window fits it");
    assert!(shown(host) && shown(plugin), "the plugin shows in its clip");
    assert!(!shown(clip), "nothing shows before it is placed");
    assert_eq!(editor.screen_rect(), None, "not placed yet");

    // Placed whole.
    let at = Rect::new(10.0, 20.0, w, h);
    editor.place(at, None, height, true);
    assert!(shown(clip), "placed: the clip container shows");
    assert_eq!(
        placed(clip),
        (px(10.0, scale), px(20.0, scale), natural.0, natural.1),
        "the clip container is the placement, in pixels"
    );
    assert_eq!(placed(host), (0, 0, natural.0, natural.1));
    let on_screen = editor.screen_rect().expect("placed in a window");
    assert_eq!((on_screen.w as i32, on_screen.h as i32), natural);

    // Its left half scrolled out of a dock: the visible half shows, and
    // the plugin's window keeps its size behind the cut.
    let dock = Rect::new(10.0 + w / 2.0, 0.0, 2000.0, 2000.0);
    editor.place(at, Some(dock), height, true);
    let cut = px(10.0 + w / 2.0, scale) - px(10.0, scale);
    assert_eq!(
        placed(clip),
        (
            px(10.0 + w / 2.0, scale),
            px(20.0, scale),
            natural.0 - cut,
            natural.1
        ),
        "the clip container is the visible part"
    );
    assert_eq!(placed(host), (-cut, 0, natural.0, natural.1));
    assert_eq!((placed(plugin).2, placed(plugin).3), natural);

    // Placed at half size: the host says the scale and the plugin draws
    // that much smaller, in a host window that follows it.
    editor.place(Rect::new(10.0, 20.0, w / 2.0, h / 2.0), None, height, true);
    let half = (placed(plugin).2, placed(plugin).3);
    assert!(
        (half.0 - natural.0 / 2).abs() <= 1 && (half.1 - natural.1 / 2).abs() <= 1,
        "placed at half size the plugin's window is {half:?}, of {natural:?}"
    );
    assert_eq!((placed(host).2, placed(host).3), half);
    assert_eq!(editor.size(), (w, h), "the natural size is what it was");
    editor.place(at, None, height, true);
    assert_eq!(
        (placed(plugin).2, placed(plugin).3),
        natural,
        "and its natural size again"
    );
    assert_eq!(placed(host), (0, 0, natural.0, natural.1));
    assert_eq!(editor.take_resize(), None, "the host's scale is no resize");

    // The plugin lives on this thread's messages: its repaint timer
    // arrives through the pump.
    assert!(
        pump(Duration::from_secs(5), |m| m.hwnd == plugin
            && m.message == WM_TIMER),
        "no WM_TIMER reached the plugin's window in 5 s of pumping"
    );
    // Let it settle: no repaint pending.
    let paints = |m: &MSG| m.hwnd == plugin && m.message == WM_PAINT;
    let settling = Instant::now();
    while pump(Duration::from_millis(300), paints) {
        assert!(
            settling.elapsed() < Duration::from_secs(10),
            "the face never stops repainting"
        );
    }
    let before = drawn(plugin);
    assert!(
        before.chunks_exact(4).any(|p| p[..3] != before[..3]),
        "the plugin draws a blank face"
    );
    assert_eq!(before, drawn(plugin), "a settled face draws the same twice");

    // A parameter the host changes shows on the face the plugin draws;
    // and where a desktop shows windows, the plugin's next timer asks
    // for the repaint itself.
    let tilt = hosted.controller.param_index("Tilt").expect("Tilt's Tilt");
    hosted.set(tilt, 6.0);
    if parent.on_a_desktop() {
        assert!(
            pump(Duration::from_secs(5), paints),
            "the plugin asked for no repaint after its parameter changed"
        );
    } else {
        println!(
            "no desktop in this session: windows are never painted, the repaint is not checked"
        );
        assert!(pump(Duration::from_secs(5), |m| m.hwnd == plugin
            && m.message == WM_TIMER));
    }
    assert_ne!(
        before,
        drawn(plugin),
        "the face does not show the changed parameter"
    );

    // Hidden.
    editor.place(at, None, height, false);
    assert!(!shown(clip), "hidden: the clip container does not show");
    assert_eq!(editor.screen_rect(), None, "hidden");

    // Closed: the plugin's window and both of ours are destroyed.
    drop(editor);
    assert!(
        parent.descendants().is_empty(),
        "closing left windows under the parent"
    );
    for (window, what) in [(clip, "clip"), (host, "host"), (plugin, "plugin")] {
        // SAFETY: a handle, live or not.
        assert_eq!(unsafe { IsWindow(window) }, 0, "the {what} window lives on");
    }
}

fn opens_and_closes_twenty_times(format: Format) {
    let parent = Parent::new();
    let hosted = Hosted::open(format, "twenty");
    let height = parent.height();
    let cycle = || {
        let editor = hosted.editor(&parent);
        let (w, h) = editor.size();
        editor.place(Rect::new(0.0, 0.0, w, h), None, height, true);
        tree(&parent);
        pump(Duration::from_millis(40), |_| false);
        drop(editor);
        pump(Duration::from_millis(10), |_| false);
        assert!(parent.descendants().is_empty());
    };
    let empty = thread_windows();
    cycle();
    assert_eq!(
        thread_windows(),
        empty,
        "one open and close changed this thread's window count"
    );
    for _ in 0..20 {
        cycle();
    }
    assert_eq!(
        thread_windows(),
        empty,
        "twenty opens and closes changed this thread's window count"
    );
}

/// A window the system will not make is reported as the call that
/// failed with the system's error, and nothing is left of the editor.
fn is_refused_under_a_window_that_is_gone(format: Format) {
    let parent = Parent::new();
    let hosted = Hosted::open(format, "refused");
    let gone = Parent::new().0;
    assert!(!gone.is_null());
    let owner = hosted.controller.editor_owner().unwrap();
    // SAFETY: the controller outlives the call; `gone` is a handle of
    // this thread's that names no window any more.
    let refused = unsafe {
        match owner {
            EditorOwner::Vst3(owner) => Editor::open_vst3(owner, gone),
            EditorOwner::Clap(plugin) => Editor::open_clap(plugin, gone),
        }
    }
    .err();
    const ERROR_INVALID_WINDOW_HANDLE: i32 = 1400;
    assert_eq!(
        refused,
        Some(EditorError::Refused {
            call: "CreateWindowExW",
            result: ERROR_INVALID_WINDOW_HANDLE
        })
    );
    // The plugin's editor was let go: it opens under a live window.
    drop(hosted.editor(&parent));
    assert!(parent.descendants().is_empty());
}

#[test]
fn a_vst3_editor_is_refused_under_a_window_that_is_gone() {
    is_refused_under_a_window_that_is_gone(Format::Vst3);
}

#[test]
fn a_clap_editor_is_refused_under_a_window_that_is_gone() {
    is_refused_under_a_window_that_is_gone(Format::Clap);
}

#[test]
fn a_vst3_editor_embeds_under_a_parent_window() {
    embeds(Format::Vst3);
}

#[test]
fn a_clap_editor_embeds_under_a_parent_window() {
    embeds(Format::Clap);
}

#[test]
fn a_vst3_editor_opens_and_closes_twenty_times_without_a_leaked_window() {
    opens_and_closes_twenty_times(Format::Vst3);
}

#[test]
fn a_clap_editor_opens_and_closes_twenty_times_without_a_leaked_window() {
    opens_and_closes_twenty_times(Format::Clap);
}
