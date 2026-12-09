//! A parent window for an editor, and reading a window tree, its
//! messages and its drawing back. Nothing here needs a visible desktop,
//! so it holds in a session nobody is logged in to.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, MapWindowPoints, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DestroyWindow, DispatchMessageW, EnumChildWindows,
    EnumThreadWindows, GetClientRect, GetParent, GetWindow, GetWindowLongW, IsWindowVisible,
    PeekMessageW, SendMessageW, SetWindowLongPtrW, SetWindowPos, TranslateMessage, GWLP_WNDPROC,
    GWL_STYLE, GW_CHILD, MSG, PM_REMOVE, PRF_CLIENT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, WM_PRINTCLIENT, WNDPROC, WS_CLIPCHILDREN, WS_POPUP, WS_VISIBLE,
};

/// The parent's client area, device pixels.
pub const PARENT: (i32, i32) = (1000, 800);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A borderless, shown top-level window of [`PARENT`]'s size: what an
/// app's window is to an editor. Destroyed when dropped.
pub struct Parent(pub HWND);

impl Parent {
    pub fn new() -> Parent {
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
    pub fn scale(&self) -> f64 {
        // SAFETY: our live window.
        match unsafe { GetDpiForWindow(self.0) } {
            0 => 1.0,
            dpi => f64::from(dpi) / 96.0,
        }
    }

    /// The client area's height in points: what an app hands `place`.
    pub fn height(&self) -> f64 {
        f64::from(PARENT.1) / self.scale()
    }

    /// Whether the session has a desktop that shows windows (a logged-in
    /// one): elsewhere (a service, SSH) nothing is ever visible on
    /// screen, so no window is ever asked to paint.
    pub fn on_a_desktop(&self) -> bool {
        // SAFETY: our live window.
        unsafe { IsWindowVisible(self.0) != 0 }
    }

    /// Every window under this one, at any depth.
    pub fn descendants(&self) -> Vec<HWND> {
        let mut found: Vec<HWND> = Vec::new();
        // SAFETY: our live window; `collect` gets the vector it expects.
        unsafe { EnumChildWindows(self.0, Some(collect), &raw mut found as LPARAM) };
        found
    }

    /// The three windows an open editor adds under this one, outermost
    /// first: the clip container, the host window, the plugin's own.
    pub fn tree(&self) -> (HWND, HWND, HWND) {
        let clip = only_child(self.0, "clip container under the parent");
        let host = only_child(clip, "host window in the clip container");
        let plugin = only_child(host, "plugin window in the host window");
        assert_eq!(
            self.descendants().len(),
            3,
            "an open editor is exactly three windows"
        );
        (clip, host, plugin)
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
pub fn thread_windows() -> usize {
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
pub fn placed(window: HWND) -> (i32, i32, i32, i32) {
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
pub fn shown(window: HWND) -> bool {
    // SAFETY: a window handle.
    unsafe { GetWindowLongW(window, GWL_STYLE) as u32 & WS_VISIBLE != 0 }
}

/// Dispatch this thread's queued messages until `done` says so about
/// one (before it is dispatched) or `limit` passes. Whether `done` did.
pub fn pump(limit: Duration, mut done: impl FnMut(&MSG) -> bool) -> bool {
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
pub fn drawn(window: HWND) -> Vec<u8> {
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

thread_local! {
    /// The procedure of the window this thread watches (0: none).
    static WATCHED: Cell<isize> = const { Cell::new(0) };
    /// The messages that reached it since they were last taken.
    static REACHED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// Every message that reaches one window's procedure, recorded: a
/// queued message (a timer, a paint) reaches it only when the thread's
/// loop dispatches it, so this tells a loop that serves the window from
/// one that does not. One per thread at a time; drop it before the
/// window goes.
pub struct Watch(HWND);

impl Watch {
    pub fn new(window: HWND) -> Watch {
        assert_eq!(WATCHED.get(), 0, "this thread already watches a window");
        // SAFETY: a live window of this thread; `record` passes every
        // message on to the procedure it replaces.
        let previous =
            unsafe { SetWindowLongPtrW(window, GWLP_WNDPROC, record as *const () as isize) };
        assert_ne!(previous, 0, "{}", std::io::Error::last_os_error());
        WATCHED.set(previous);
        REACHED.take();
        Watch(window)
    }

    /// The messages that reached the window since the last call, in order.
    pub fn take(&self) -> Vec<u32> {
        REACHED.take()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the live window `new` took, given its own procedure back.
        unsafe { SetWindowLongPtrW(self.0, GWLP_WNDPROC, WATCHED.replace(0)) };
    }
}

unsafe extern "system" fn record(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    REACHED.with_borrow_mut(|reached| reached.push(message));
    // SAFETY: the window's own procedure (a `Watch` is installed), with
    // the message as it arrived.
    unsafe {
        let previous = std::mem::transmute::<isize, WNDPROC>(WATCHED.get());
        CallWindowProcW(previous, hwnd, message, w, l)
    }
}
