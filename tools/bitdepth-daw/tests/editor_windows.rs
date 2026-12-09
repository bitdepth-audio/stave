//! A plugin's editor in Bloom on Windows, below the window: Bloom's API
//! opens no editor (the dock does, in the app's window), so this drives
//! what the dock drives. Tilt (built beside this test) is opened as a
//! Bloom insert from its VST3 and from its CLAP, its editor opened the
//! way the dock opens one under a window this test makes, and the thread
//! then runs only Bloom's windowless loop (`service_run_loop`, as
//! `bitdepth open --headless` does): the loop must serve the plugin's
//! window (a timer of the thread's fires, and a parameter set through
//! the insert's control shows on the face the plugin draws).
//!
//! Nothing here needs a visible desktop: the face is read through
//! `WM_PRINTCLIENT`, the plugin's own drawing into a bitmap.

#![cfg(windows)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bitdepth_daw::plugins::service_run_loop;
use bitdepth_editor::Rect;
use bitdepth_engine::{InlinePool, ProcessContext, Processor, Transport};
use bitdepth_plugins::{Format, Insert, Kind, PluginId, PluginInfo};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetClientRect, GetWindow, KillTimer, SendMessageW, SetTimer,
    GW_CHILD, PRF_CLIENT, WM_PRINTCLIENT, WS_CLIPCHILDREN, WS_POPUP, WS_VISIBLE,
};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 256;
/// The parent's client area, device pixels (and points: `place` is
/// told a window this many points tall, so one point is one pixel).
const PARENT: (i32, i32) = (1000, 800);

/// Tilt's library, built beside this test (a dev-dependency), installed
/// in a scratch folder as Windows hosts find each format.
fn install(format: Format) -> PathBuf {
    let deps = std::env::current_exe().unwrap();
    let lib = deps.parent().unwrap().join("stave_tilt_vst3.dll");
    assert!(lib.is_file(), "no plugin library at {}", lib.display());
    let root = std::env::temp_dir().join(format!("bloom-editor-{}", std::process::id()));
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
        Format::AudioUnit => unreachable!("Audio Units are a macOS format"),
    };
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::copy(lib, &binary).unwrap();
    plugin
}

/// A borderless top-level window: what Bloom's window is to an editor.
fn parent() -> HWND {
    let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
    // SAFETY: a system class, no parent, no menu, no creation data.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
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
    hwnd
}

fn child(window: HWND, what: &str) -> HWND {
    // SAFETY: a live window.
    let child = unsafe { GetWindow(window, GW_CHILD) };
    assert!(!child.is_null(), "no {what}");
    child
}

/// What `window` draws into a bitmap of its client size (BGRX).
fn drawn(window: HWND) -> Vec<u8> {
    let mut r = RECT::default();
    // SAFETY: a live window; `r` is ours.
    unsafe { GetClientRect(window, &mut r) };
    let (w, h) = (r.right, r.bottom);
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

static TICKS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn tick(_window: HWND, _message: u32, _id: usize, _time: u32) {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

#[test]
fn the_windowless_loop_serves_the_threads_messages_for_its_period() {
    // A timer with a callback fires only when its message is dispatched.
    // SAFETY: a thread timer (no window) with our callback, killed below.
    let timer = unsafe { SetTimer(ptr::null_mut(), 0, 10, Some(tick)) };
    assert_ne!(timer, 0, "no timer");
    let began = Instant::now();
    service_run_loop(Duration::from_millis(400));
    let took = began.elapsed();
    // SAFETY: the timer made above.
    unsafe { KillTimer(ptr::null_mut(), timer) };
    let ticks = TICKS.load(Ordering::Relaxed);
    assert!(
        ticks >= 10,
        "a 10 ms timer fired {ticks} times in 400 ms of Bloom's windowless loop"
    );
    assert!(
        (Duration::from_millis(400)..Duration::from_millis(600)).contains(&took),
        "the loop ran {took:?} for a 400 ms period"
    );
}

fn an_inserts_editor_lives_on_the_windowless_loop(format: Format) {
    let info = PluginInfo {
        id: PluginId::Bundle(install(format)),
        name: "Stave Tilt".into(),
        vendor: String::new(),
        format,
        kind: Kind::Effect,
    };
    let (mut processor, mut control) =
        Insert::open(&info, RATE, BLOCK).unwrap_or_else(|e| panic!("Tilt does not open: {e}"));
    processor.prepare(RATE, BLOCK);
    let parent = parent();
    let owner = control.editor_owner().expect("a format with editors");
    // SAFETY: this thread made the parent and opened the insert; the
    // editor is dropped before both, below.
    let editor = unsafe { bitdepth_daw::dock::open(owner, parent) }
        .unwrap_or_else(|e| panic!("the editor does not open: {e}"));
    let (w, h) = editor.size();
    assert!(w > 0.0 && h > 0.0, "preferred size {w} × {h}");
    editor.place(Rect::new(0.0, 0.0, w, h), None, f64::from(PARENT.1), true);
    let face = child(
        child(child(parent, "clip container"), "host window"),
        "face",
    );

    service_run_loop(Duration::from_millis(300));
    let before = drawn(face);
    assert!(
        before.chunks_exact(4).any(|p| p[..3] != before[..3]),
        "the plugin draws a blank face"
    );

    // Tilt's first parameter, set as the API sets one: through the
    // insert's control, taken by the processor at its next block.
    assert!(control.set_value(0, 1.0), "a settable parameter");
    let quiet = [0.0f32; BLOCK];
    let (mut left, mut right) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let mut outputs: [&mut [f32]; 2] = [&mut left, &mut right];
    processor.process(&mut ProcessContext {
        inputs: &[&quiet, &quiet],
        outputs: &mut outputs,
        frames: BLOCK,
        events: &[],
        transport: Transport::default(),
        pool: &InlinePool,
    });
    control.poll();
    service_run_loop(Duration::from_millis(300));
    assert_ne!(
        before,
        drawn(face),
        "the face does not show the parameter Bloom set"
    );

    drop(editor);
    // SAFETY: a live window.
    assert!(
        unsafe { GetWindow(parent, GW_CHILD) }.is_null(),
        "closing the editor left a window under Bloom's"
    );
    drop((processor, control));
    // SAFETY: our window, on its thread.
    unsafe { DestroyWindow(parent) };
}

#[test]
fn a_vst3_inserts_editor_lives_on_the_windowless_loop() {
    an_inserts_editor_lives_on_the_windowless_loop(Format::Vst3);
}

#[test]
fn a_clap_inserts_editor_lives_on_the_windowless_loop() {
    an_inserts_editor_lives_on_the_windowless_loop(Format::Clap);
}
