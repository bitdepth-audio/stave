//! [`Editor`] on macOS: the plugin's view inside two NSViews this crate
//! owns, added to the window's root view (so they float over the app's
//! own drawing):
//!
//! ```text
//! root view (eframe's)
//! └─ clip   the visible part of the placement; masksToBounds
//!    └─ host  the full placement, offset by what is cut away; its
//!       │     bounds are the editor's natural size, so a smaller frame
//!       │     scales the drawing and the mouse together
//!       └─ the plugin's own view
//! ```
//!
//! ```text
//! appkit.rs  the typed objc_msgSend calls; View, one owned NSView
//! vst3.rs    IEditController → IPlugView, and the host's IPlugFrame
//! clap.rs    clap.gui: create / set_parent / show / hide / destroy
//! ```

mod appkit;
mod clap;
mod vst3;

use std::cell::Cell;
use std::ffi::c_void;

use stave_vst3_sys::FUnknown;

use self::appkit::View;
use self::clap::ClapGui;
use self::vst3::Vst3View;
use crate::geometry::{self, Frames, Rect};
use crate::EditorError;

/// The plugin's half of an editor; dropped first (see [`Editor`]).
enum Plugin {
    Vst3(Vst3View),
    Clap(ClapGui),
}

impl Plugin {
    fn size(&self) -> (f64, f64) {
        match self {
            Plugin::Vst3(v) => v.size(),
            Plugin::Clap(c) => c.size(),
        }
    }
}

/// A hosted plugin's own editor, embedded in an app window.
///
/// **Main thread only**, as AppKit and both plugin formats require: an
/// `Editor` is not `Send`, and every `open_*` must be called on the main
/// thread.
///
/// **Teardown order**: dropping it detaches the plugin's view (VST3
/// `removed`, CLAP `destroy`), releases the editor's references, then
/// removes its NSViews. Drop it *before* the plugin instance (and,
/// for a split plugin, its `Controller`) — the editor borrows them.
pub struct Editor {
    // ---- dropped in declaration order: the plugin detaches from the
    // host view before the host view goes.
    plugin: Plugin,
    host: View,
    clip: View,
    /// What the last `place` set: unchanged placements make no AppKit
    /// calls.
    placed: Cell<Option<(Frames, (f64, f64))>>,
}

impl Editor {
    /// Open a VST3 plugin's editor under `parent` (see [`parent_view`]).
    /// `owner` is the instance's edit controller, or a single-object
    /// component (which is its own controller): the live instance's,
    /// never a second one (it would edit a ghost).
    ///
    /// # Safety
    /// `owner` is a live VST3 object and `parent` a live NSView, both
    /// outliving the editor; main thread only.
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
        let mut view = unsafe { Vst3View::create(owner)? };
        // SAFETY: the caller's contract.
        let (host, clip) = unsafe { Self::views(parent, view.size()) };
        // SAFETY: `host` lives as long as the editor (field order).
        unsafe { view.attach(host.as_ptr())? };
        Ok(Self::new(Plugin::Vst3(view), host, clip))
    }

    /// Open a CLAP plugin's editor (its `clap.gui`, embedded as a
    /// `cocoa` view) under `parent` (see [`parent_view`]). A CLAP editor
    /// keeps the size it opened at: plugin-initiated resizes need the
    /// host's `clap.gui`, which stave-host does not offer yet.
    ///
    /// # Safety
    /// `plugin` is a live, initialised CLAP plugin and `parent` a live
    /// NSView, both outliving the editor; main thread only (the thread
    /// the host calls the plugin's main thread).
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
        let gui = unsafe { ClapGui::create(plugin)? };
        // SAFETY: the caller's contract.
        let (host, clip) = unsafe { Self::views(parent, gui.size()) };
        // SAFETY: `host` lives as long as the editor (field order).
        unsafe { gui.attach(host.as_ptr())? };
        Ok(Self::new(Plugin::Clap(gui), host, clip))
    }

    /// The clip and host views, hidden, the host inside the clip inside
    /// `parent`.
    ///
    /// # Safety
    /// `parent` is a live NSView; main thread.
    unsafe fn views(parent: *mut c_void, (w, h): (f64, f64)) -> (View, View) {
        // SAFETY: main thread (the caller's contract).
        let (host, clip) = unsafe { (View::new(w, h), View::new(w, h)) };
        clip.clip_to_bounds();
        // SAFETY: `clip` is live; `parent` is (the caller's contract).
        unsafe {
            host.add_to(clip.as_ptr());
            clip.add_to(parent);
        }
        host.set_hidden(false);
        (host, clip)
    }

    fn new(plugin: Plugin, host: View, clip: View) -> Self {
        Editor {
            plugin,
            host,
            clip,
            placed: Cell::new(None),
        }
    }

    /// The editor's natural size in points: what the plugin asked for
    /// (its latest resize, for a VST3 that resized itself). Lay out
    /// around it each frame.
    pub fn size(&self) -> (f64, f64) {
        self.plugin.size()
    }

    /// The new size once after the plugin resized itself (VST3
    /// `IPlugFrame::resizeView`), so an app can re-lay out; `None`
    /// otherwise. [`size`](Self::size) always has the current size.
    pub fn take_resize(&self) -> Option<(f64, f64)> {
        match &self.plugin {
            Plugin::Vst3(v) => v.take_resized().then(|| v.size()),
            Plugin::Clap(_) => None,
        }
    }

    /// Show the editor at `at` (window points, top-left origin, y down
    /// — egui's), cut to `clip` (`None`: uncut), in a window
    /// `window_height` points tall (AppKit's origin is the bottom-left).
    /// Call it every frame.
    ///
    /// - `at` smaller than [`size`](Self::size) scales the editor down
    ///   (drawing and mouse together); [`fit_centered`] computes the
    ///   "fill a panel" rect.
    /// - Only the part of `at` inside `clip` shows: the rest is cut
    ///   away by a clipping container (`masksToBounds`), so a view
    ///   scrolled half out of a dock shows its visible half.
    /// - `visible == false`, or nothing inside `clip`, hides it (a CLAP
    ///   GUI is told `hide`, and `show` again when it reappears).
    ///
    /// The native view floats above everything the app draws: hide it
    /// while app UI (a popup, a palette) overlaps it.
    ///
    /// [`fit_centered`]: crate::fit_centered
    pub fn place(&self, at: Rect, clip: Option<Rect>, window_height: f64, visible: bool) {
        let frames = visible
            .then(|| geometry::frames(at, clip, window_height))
            .flatten();
        let Some(frames) = frames else {
            if self.placed.take().is_some() {
                self.clip.set_hidden(true);
            }
            self.show(false);
            return;
        };
        let size = self.size();
        let placed = Some((frames, size));
        if self.placed.get() != placed {
            if self.placed.get().is_none() {
                self.clip.set_hidden(false);
            }
            self.clip.set_frame(frames.clip);
            self.host.set_frame(frames.view);
            self.host.set_bounds_size(size);
            self.placed.set(placed);
        }
        self.show(true);
    }

    fn show(&self, shown: bool) {
        if let Plugin::Clap(gui) = &self.plugin {
            gui.set_shown(shown);
        }
    }

    /// The visible part of the editor on screen, in global points from
    /// the primary display's top-left (what `screencapture -R` takes);
    /// `None` while it isn't shown.
    pub fn screen_rect(&self) -> Option<Rect> {
        self.placed.get()?;
        self.clip.screen_rect()
    }
}
