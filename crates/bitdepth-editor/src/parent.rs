//! The parent an editor embeds in: the window's root NSView.

use std::ffi::c_void;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The window's root NSView — the `parent` for [`Editor`](crate::Editor)
/// — from anything with a window handle: eframe 0.27's `Frame` (in
/// `App::update`) or `CreationContext` (in the app's constructor).
/// `None` off macOS, or before the window exists.
pub fn parent_view(window: &impl HasWindowHandle) -> Option<*mut c_void> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr()),
        _ => None,
    }
}
