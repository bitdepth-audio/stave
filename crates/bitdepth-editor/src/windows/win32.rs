//! The few Win32 calls an embed makes: [`Window`], one owned child
//! window of this crate's own class (it draws nothing and handles
//! nothing: it only positions and clips what is inside it), and the
//! parent window's metrics.

use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{GetLastError, HWND, RECT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowRect, RegisterClassExW,
    SetWindowPos, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, USER_DEFAULT_SCREEN_DPI, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_VISIBLE,
};

use crate::geometry::{PixelRect, Rect};
use crate::EditorError;

/// The class of every [`Window`], as a nul-terminated UTF-16 name.
const CLASS: &[u16] = &{
    let ascii = *b"BitdepthEditorEmbed\0";
    let mut wide = [0u16; 20];
    let mut i = 0;
    while i < ascii.len() {
        wide[i] = ascii[i] as u16;
        i += 1;
    }
    wide
};

/// The system refused `call`: its name, and this thread's last error.
fn refused(call: &'static str) -> EditorError {
    // SAFETY: reads this thread's last error.
    let code = unsafe { GetLastError() };
    EditorError::Refused {
        call,
        // A Win32 error code is a DWORD; `result` carries its bits.
        result: i32::from_ne_bytes(code.to_ne_bytes()),
    }
}

/// Register [`CLASS`] once for the process (an app never unloads, so it
/// is never unregistered).
fn class() -> Result<(), EditorError> {
    static REGISTERED: OnceLock<Result<(), EditorError>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(DefWindowProcW),
                cbClsExtra: 0,
                cbWndExtra: 0,
                // SAFETY: a null name asks for the process's own module.
                hInstance: unsafe { GetModuleHandleW(ptr::null()) },
                hIcon: ptr::null_mut(),
                hCursor: ptr::null_mut(),
                // No brush: the container never erases over the plugin.
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: CLASS.as_ptr(),
                hIconSm: ptr::null_mut(),
            };
            // SAFETY: a filled class description whose name is a static.
            if unsafe { RegisterClassExW(&class) } == 0 {
                return Err(refused("RegisterClassExW"));
            }
            Ok(())
        })
        .clone()
}

/// One child window this crate made. Dropping it destroys it (and any
/// window still inside it).
///
/// A window belongs to the thread that made it: `Window` is not `Send`
/// (the raw handle), so every call stays there.
pub(crate) struct Window(HWND);

impl Window {
    /// A child of `parent`, `w` × `h` device pixels at its origin,
    /// clipping what is inside it; shown with its parent, or hidden.
    ///
    /// # Safety
    /// `parent` is a live window of this thread.
    pub unsafe fn new(parent: HWND, (w, h): (i32, i32), shown: bool) -> Result<Self, EditorError> {
        class()?;
        let style = WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
        let style = if shown { style | WS_VISIBLE } else { style };
        // SAFETY: the registered class; a live parent (the caller's
        // contract); no menu, module or creation data.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                CLASS.as_ptr(),
                ptr::null(),
                style,
                0,
                0,
                w,
                h,
                parent,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(refused("CreateWindowExW"));
        }
        Ok(Window(hwnd))
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    /// Hide or show it where it is. (Not `ShowWindow`: a process's
    /// first call of that takes its launcher's show command instead.)
    pub fn set_hidden(&self, hidden: bool) {
        let show = if hidden {
            SWP_HIDEWINDOW
        } else {
            SWP_SHOWWINDOW
        };
        // SAFETY: `Window`'s invariant (a live window, on its thread).
        unsafe {
            SetWindowPos(
                self.0,
                ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | show,
            )
        };
    }

    /// The window's place in its parent's client area.
    pub fn set_rect(&self, r: PixelRect) {
        // SAFETY: `Window`'s invariant.
        unsafe {
            SetWindowPos(
                self.0,
                ptr::null_mut(),
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }

    /// The window on screen, in device pixels from the primary
    /// display's top-left.
    pub fn screen_rect(&self) -> Option<Rect> {
        let mut r = RECT::default();
        // SAFETY: `Window`'s invariant; `r` is ours.
        (unsafe { GetWindowRect(self.0, &mut r) } != 0).then(|| {
            Rect::new(
                f64::from(r.left),
                f64::from(r.top),
                f64::from(r.right - r.left),
                f64::from(r.bottom - r.top),
            )
        })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: `Window`'s invariant. (A parent destroyed first took
        // this window with it; destroying a dead handle only fails.)
        unsafe { DestroyWindow(self.0) };
    }
}

/// The height of `window`'s client area in device pixels; 0 for a
/// window that is gone.
///
/// # Safety
/// `window` is a window handle of this process (live or not).
pub(crate) unsafe fn client_height(window: HWND) -> i32 {
    let mut r = RECT::default();
    // SAFETY: the caller's contract; `r` is ours.
    unsafe { GetClientRect(window, &mut r) };
    r.bottom - r.top
}

/// The device pixels per point `window` is shown at (its DPI over the
/// system's 96); 1 where the system reports none.
///
/// # Safety
/// As [`client_height`].
pub(crate) unsafe fn dpi_scale(window: HWND) -> f64 {
    // SAFETY: the caller's contract.
    match unsafe { GetDpiForWindow(window) } {
        0 => 1.0,
        dpi => f64::from(dpi) / f64::from(USER_DEFAULT_SCREEN_DPI),
    }
}

/// Whether `window` is shown and its top-level window not minimized.
///
/// # Safety
/// As [`client_height`].
pub(crate) unsafe fn showing(window: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetAncestor, IsIconic, IsWindowVisible, GA_ROOT,
    };
    // SAFETY: the caller's contract.
    unsafe {
        if IsWindowVisible(window) == 0 {
            return false;
        }
        let root = GetAncestor(window, GA_ROOT);
        IsIconic(if root.is_null() { window } else { root }) == 0
    }
}
