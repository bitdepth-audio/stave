//! [`Editor`] on Windows: the plugin's window inside two child windows
//! this crate owns, children of the app's window (so they sit over the
//! app's own drawing), the same tree as on macOS:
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
//! placement.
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

use clap_sys::ext::gui::{clap_window, clap_window_handle, CLAP_WINDOW_API_WIN32};
use stave_vst3_sys::FUnknown;

use self::win32::Window;
use crate::geometry::{self, Rect, Windows};
use crate::plugin::{ClapGui, Plugin, Vst3View};
use crate::EditorError;

/// Who decides the device pixels per point an editor draws at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scaling {
    /// The host: the plugin draws at the scale it is told.
    Host,
    /// The plugin: it reads the display's scale itself (or ignores it).
    Plugin,
}

impl Scaling {
    /// From whether the plugin took the scale it was first told.
    fn of(took: bool) -> Self {
        if took {
            Scaling::Host
        } else {
            Scaling::Plugin
        }
    }
}

/// A hosted plugin's own editor, embedded in an app window.
///
/// **One thread**, the one that owns the app's window and pumps its
/// messages: an `Editor` is not `Send`, and every `open_*` must be
/// called there.
///
/// **Teardown order**: dropping it detaches the plugin's view (VST3
/// `removed`, CLAP `destroy`), releases the editor's references, then
/// destroys its windows. Drop it *before* the plugin instance (and,
/// for a split plugin, its `Controller`) — the editor borrows them.
pub struct Editor {
    // ---- dropped in declaration order: the plugin detaches from the
    // host window before the host window goes.
    plugin: Plugin,
    host: Window,
    clip: Window,
    /// The app's window (never owned).
    parent: *mut c_void,
    scaling: Scaling,
    /// The device pixels per point the plugin draws at now.
    drawn: Cell<f64>,
    /// The editor's size in points when drawn at the display's scale.
    natural: Cell<(f64, f64)>,
    /// A resize of the plugin's own the app has not taken yet.
    resized: Cell<bool>,
    /// What the last `place` set: unchanged placements move no window.
    placed: Cell<Option<Windows>>,
}

impl Editor {
    /// Open a VST3 plugin's editor under `parent` (see [`parent_view`]).
    /// `owner` is the instance's edit controller, or a single-object
    /// component (which is its own controller): the live instance's,
    /// never a second one (it would edit a ghost).
    ///
    /// # Safety
    /// `owner` is a live VST3 object and `parent` a live window (an
    /// HWND) of this thread, both outliving the editor.
    ///
    /// [`parent_view`]: crate::parent_view
    pub unsafe fn open_vst3(
        owner: *mut FUnknown,
        parent: *mut c_void,
    ) -> Result<Editor, EditorError> {
        if parent.is_null() {
            return Err(EditorError::Null);
        }
        // SAFETY: the caller's contract.
        let (mut view, scale) = unsafe { (Vst3View::create(owner)?, win32::dpi_scale(parent)) };
        let scaling = Scaling::of(view.set_scale(scale));
        // SAFETY: the caller's contract.
        let (host, clip) = unsafe { Self::windows(parent, view.size())? };
        // SAFETY: `host` lives as long as the editor (field order).
        unsafe { view.attach(host.as_ptr(), c"HWND")? };
        Ok(Self::new(
            Plugin::Vst3(view),
            (host, clip, parent),
            scaling,
            scale,
        ))
    }

    /// Open a CLAP plugin's editor (its `clap.gui`, embedded as a
    /// `win32` window) under `parent` (see [`parent_view`]). A CLAP
    /// editor keeps its natural size: plugin-initiated resizes need the
    /// host's `clap.gui`, which stave-host does not offer yet.
    ///
    /// # Safety
    /// `plugin` is a live, initialised CLAP plugin and `parent` a live
    /// window (an HWND) of this thread, both outliving the editor; the
    /// thread is the one the host calls the plugin's main thread.
    ///
    /// [`parent_view`]: crate::parent_view
    pub unsafe fn open_clap(
        plugin: *const clap_sys::plugin::clap_plugin,
        parent: *mut c_void,
    ) -> Result<Editor, EditorError> {
        if parent.is_null() {
            return Err(EditorError::Null);
        }
        // SAFETY: the caller's contract.
        let (gui, scale) = unsafe {
            (
                ClapGui::create(plugin, CLAP_WINDOW_API_WIN32)?,
                win32::dpi_scale(parent),
            )
        };
        let scaling = Scaling::of(gui.set_scale(scale));
        // SAFETY: the caller's contract.
        let (host, clip) = unsafe { Self::windows(parent, gui.size())? };
        let window = clap_window {
            api: CLAP_WINDOW_API_WIN32.as_ptr(),
            specific: clap_window_handle {
                win32: host.as_ptr(),
            },
        };
        // SAFETY: `host` lives as long as the editor (field order).
        unsafe { gui.attach(&window)? };
        Ok(Self::new(
            Plugin::Clap(gui),
            (host, clip, parent),
            scaling,
            scale,
        ))
    }

    /// The host and clip windows, the clip hidden, the host inside the
    /// clip inside `parent`.
    ///
    /// # Safety
    /// `parent` is a live window of this thread.
    unsafe fn windows(
        parent: *mut c_void,
        (w, h): (f64, f64),
    ) -> Result<(Window, Window), EditorError> {
        let size = (w as i32, h as i32);
        // SAFETY: the caller's contract.
        let clip = unsafe { Window::new(parent, size, false)? };
        // SAFETY: `clip` is the live window just made, on this thread.
        let host = unsafe { Window::new(clip.as_ptr(), size, true)? };
        Ok((host, clip))
    }

    /// The editor around an attached `plugin` drawing at `scale`.
    fn new(
        plugin: Plugin,
        (host, clip, parent): (Window, Window, *mut c_void),
        scaling: Scaling,
        scale: f64,
    ) -> Self {
        // A plugin may settle its size only once it has a parent (one
        // that reads the parent's DPI).
        plugin.measure();
        let editor = Editor {
            plugin,
            host,
            clip,
            parent,
            scaling,
            drawn: Cell::new(scale),
            natural: Cell::new((0.0, 0.0)),
            resized: Cell::new(false),
            placed: Cell::new(None),
        };
        editor.natural.set(editor.points());
        editor
    }

    /// The plugin's size now, in points at the scale it draws at.
    fn points(&self) -> (f64, f64) {
        let ((w, h), drawn) = (self.plugin.size(), self.drawn.get());
        (w / drawn, h / drawn)
    }

    /// Take in a resize of the plugin's own.
    fn sync(&self) {
        if self.plugin.take_resized() {
            self.natural.set(self.points());
            self.resized.set(true);
        }
    }

    /// The editor's natural size in points: what the plugin asked for
    /// (its latest resize, for a VST3 that resized itself). Lay out
    /// around it each frame.
    pub fn size(&self) -> (f64, f64) {
        self.sync();
        self.natural.get()
    }

    /// The new size once after the plugin resized itself (VST3
    /// `IPlugFrame::resizeView`), so an app can re-lay out; `None`
    /// otherwise. [`size`](Self::size) always has the current size.
    pub fn take_resize(&self) -> Option<(f64, f64)> {
        self.sync();
        self.resized.take().then(|| self.natural.get())
    }

    /// Show the editor at `at` (window points, top-left origin, y down
    /// — egui's), cut to `clip` (`None`: uncut), in a window
    /// `window_height` points tall (its client area's height in pixels
    /// over this is the scale points are drawn at). Call it every frame.
    ///
    /// - `at` smaller than [`size`](Self::size) asks the plugin to draw
    ///   that much smaller; a plugin that keeps its own scale is cut to
    ///   `at`. [`fit_centered`] computes the "fill a panel" rect.
    /// - Only the part of `at` inside `clip` shows: the rest is cut
    ///   away by a clipping container window, so an editor scrolled
    ///   half out of a dock shows its visible half.
    /// - `visible == false`, or nothing inside `clip`, hides it (a CLAP
    ///   GUI is told `hide`, and `show` again when it reappears).
    ///
    /// The native window sits above everything the app draws: hide it
    /// while app UI (a popup, a palette) overlaps it.
    ///
    /// [`fit_centered`]: crate::fit_centered
    pub fn place(&self, at: Rect, clip: Option<Rect>, window_height: f64, visible: bool) {
        self.sync();
        let windows = visible
            .then(|| self.windows_at(at, clip, window_height))
            .flatten();
        let Some(windows) = windows else {
            if self.placed.take().is_some() {
                self.clip.set_hidden(true);
            }
            self.plugin.set_shown(false);
            return;
        };
        if self.placed.get() != Some(windows) {
            self.clip.set_rect(windows.clip);
            self.host.set_rect(windows.view);
            if self.placed.get().is_none() {
                self.clip.set_hidden(false);
            }
            self.placed.set(Some(windows));
        }
        self.plugin.set_shown(true);
    }

    /// The windows for a placement, with the plugin drawing at the
    /// scale the placement asks (where the host says the scale).
    fn windows_at(&self, at: Rect, clip: Option<Rect>, window_height: f64) -> Option<Windows> {
        // SAFETY: the app's window (`open_*`'s contract), on its thread.
        let scale = f64::from(unsafe { win32::client_height(self.parent) }) / window_height;
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        match self.scaling {
            Scaling::Host => {
                let fit = scale * at.w / self.natural.get().0;
                if fit.is_finite()
                    && fit > 0.0
                    && fit != self.drawn.get()
                    && self.plugin.set_scale(fit)
                {
                    self.drawn.set(fit);
                }
            }
            Scaling::Plugin => {
                if scale != self.drawn.get() {
                    self.drawn.set(scale);
                    self.natural.set(self.points());
                }
            }
        }
        let (w, h) = self.plugin.size();
        geometry::windows(at, clip, scale, (w as i32, h as i32))
    }

    /// The visible part of the editor on screen, in device pixels from
    /// the primary display's top-left; `None` while it isn't shown.
    pub fn screen_rect(&self) -> Option<Rect> {
        self.placed.get()?;
        self.clip.screen_rect()
    }
}
