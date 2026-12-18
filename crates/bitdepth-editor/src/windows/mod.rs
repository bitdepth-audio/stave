//! The [`Surface`] on Windows: the plugin's window inside two child
//! windows this crate owns, children of the app's window (so they sit
//! over the app's own drawing), the same tree as on macOS:
//!
//! ```text
//! the app's window (winit's HWND)
//! └─ clip   the visible part of the placement; clips its children
//!    └─ host  the plugin's size, offset by what is cut away
//!       └─ the plugin's own window
//! ```
//!
//! Windows places child windows in device pixels and cannot scale one,
//! so an editor shown smaller than its natural size is drawn smaller by
//! the plugin: the host says the scale (VST3
//! `IPlugViewContentScaleSupport`, CLAP `set_scale`), the display's
//! pixels per point times the placement's share of the natural size. A
//! plugin that keeps its own scale stays its size and is cut to the
//! placement ([`geometry::rescale`] decides).
//!
//! The plugin's window lives on messages: the thread that opened the
//! editor must pump them (winit's event loop does; without a window,
//! `PeekMessageW` / `DispatchMessageW`).
//!
//! ```text
//! win32.rs  Window, one owned child window; the parent's metrics
//! ```

mod win32;

use std::cell::Cell;
use std::ffi::c_void;

use clap_sys::ext::gui::CLAP_WINDOW_API_WIN32;

use self::win32::Window;
use crate::geometry::{self, Rect, Rescale, Scaling};
use crate::plugin::Plugin;
use crate::surface::{Embedding, Surface};
use crate::EditorError;

/// The clip and host windows of one editor (see the module), and the
/// scale its plugin draws at.
pub(crate) struct ChildWindows {
    // ---- dropped in declaration order: the host window, then its clip.
    host: Window,
    clip: Window,
    /// The app's window (never owned).
    parent: *mut c_void,
    scaling: Scaling,
    /// The device pixels per point the plugin draws at now.
    drawn: Cell<f64>,
    /// Whether the clip window is shown.
    shown: Cell<bool>,
}

impl Surface for ChildWindows {
    const EMBEDDING: Option<Embedding> = Some(Embedding {
        vst3: c"HWND",
        clap: CLAP_WINDOW_API_WIN32,
    });

    type Placement = geometry::Windows;

    /// The plugin is first told the scale of the display `parent` is
    /// on; the windows are the size it then reports.
    unsafe fn new(parent: *mut c_void, plugin: &Plugin) -> Result<Self, EditorError> {
        // SAFETY: the caller's contract.
        let scale = unsafe { win32::dpi_scale(parent) };
        let scaling = Scaling::of(plugin.set_scale(scale));
        let (w, h) = plugin.size();
        let size = (w as i32, h as i32);
        // SAFETY: the caller's contract.
        let clip = unsafe { Window::new(parent, size, false)? };
        // SAFETY: `clip` is the live window just made, on this thread.
        let host = unsafe { Window::new(clip.as_ptr(), size, true)? };
        Ok(ChildWindows {
            host,
            clip,
            parent,
            scaling,
            drawn: Cell::new(scale),
            shown: Cell::new(false),
        })
    }

    fn host(&self) -> *mut c_void {
        self.host.as_ptr()
    }

    /// A plugin may settle its size only once it has a parent (one that
    /// reads the parent's DPI).
    fn attached(&self, plugin: &Plugin) {
        plugin.measure();
    }

    /// The plugin's pixels, at the scale it draws them at.
    fn points(&self, plugin: &Plugin) -> (f64, f64) {
        let ((w, h), drawn) = (plugin.size(), self.drawn.get());
        (w / drawn, h / drawn)
    }

    fn placement(
        &self,
        plugin: &Plugin,
        natural: &Cell<(f64, f64)>,
        at: Rect,
        clip: Option<Rect>,
        window_height: f64,
    ) -> Option<Self::Placement> {
        // SAFETY: the app's window (`new`'s contract), on its thread.
        let client_height = unsafe { win32::client_height(self.parent) };
        let scale = geometry::display_scale(client_height, window_height)?;
        let rescale = geometry::rescale(
            self.scaling,
            scale,
            at.w,
            natural.get().0,
            self.drawn.get(),
            plugin.size(),
        );
        match rescale {
            Rescale::Keep => {}
            Rescale::Ask(fit) => {
                if plugin.set_scale(fit) {
                    self.drawn.set(fit);
                }
            }
            Rescale::Follow {
                drawn,
                natural: points,
            } => {
                self.drawn.set(drawn);
                natural.set(points);
            }
        }
        let (w, h) = plugin.size();
        geometry::windows(at, clip, scale, (w as i32, h as i32))
    }

    fn apply(&self, windows: Self::Placement) {
        self.clip.set_rect(windows.clip);
        self.host.set_rect(windows.view);
    }

    fn set_hidden(&self, hidden: bool) {
        self.clip.set_hidden(hidden);
        self.shown.set(!hidden);
    }

    fn in_window(&self) -> bool {
        self.shown.get()
    }

    /// In device pixels.
    fn screen_rect(&self) -> Option<Rect> {
        self.clip.screen_rect()
    }
}

/// Whether the app's window `parent` is shown and not minimized.
///
/// # Safety
/// `parent` is a window handle of this process.
pub(crate) unsafe fn window_visible(parent: *mut c_void) -> bool {
    // SAFETY: the caller's contract.
    unsafe { win32::showing(parent) }
}
