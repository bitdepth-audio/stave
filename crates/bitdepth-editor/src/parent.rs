//! The parent an editor embeds in: the window's root NSView on macOS,
//! the window itself (its HWND) on Windows.

use std::ffi::c_void;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The window's root NSView or HWND — the `parent` for
/// [`Editor`](crate::Editor) — from anything with a window handle:
/// eframe 0.27's `Frame` (in `App::update`) or `CreationContext` (in the
/// app's constructor). `None` for any other window system, or before the
/// window exists.
pub fn parent_view(window: &impl HasWindowHandle) -> Option<*mut c_void> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr()),
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut c_void),
        _ => None,
    }
}

/// Whether the app's window can be seen at all: on screen, not
/// minimized, and (on macOS) not wholly covered by other windows, on
/// another Space or hidden with the app. An app takes its editors out of
/// the window while it cannot be seen. True where the platform cannot
/// say.
///
/// Main thread (the window's).
pub fn window_visible(window: &impl HasWindowHandle) -> bool {
    let Some(parent) = parent_view(window) else {
        return true;
    };
    #[cfg(target_os = "macos")]
    {
        // SAFETY: the window's live root view, on the main thread (this
        // function's contract).
        unsafe { crate::macos::window_visible(parent) }
    }
    #[cfg(windows)]
    {
        // SAFETY: the window's live HWND.
        unsafe { crate::windows::window_visible(parent) }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = parent;
        true
    }
}
