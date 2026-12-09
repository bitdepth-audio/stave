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
