//! The [`Surface`] on macOS: the plugin's view inside two NSViews this
//! crate owns, added to the window's root view (so they float over the
//! app's own drawing):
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
//! A hidden editor's clip view is taken out of the root view altogether
//! (and put back when it shows): out of the window, the plugin's views
//! leave the window's drawing, their window-driven timers and display
//! links stop (`window == nil`), and the plugin keeps its state for a
//! quick return.
//!
//! AppKit and both plugin formats pin all of it to the main thread.
//!
//! ```text
//! appkit.rs        the typed objc_msgSend calls; View, one owned NSView
//! paint_timing.rs  timing the plugin's paints into its EditorTiming
//! ```

mod appkit;
mod paint_timing;

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::Arc;

use clap_sys::ext::gui::CLAP_WINDOW_API_COCOA;

use self::appkit::View;
use crate::geometry::{self, Frames, Rect};
use crate::plugin::Plugin;
use crate::surface::{Embedding, Surface};
use crate::{EditorError, EditorTiming};

/// Views under one editor whose paints are timed, at most.
const TIMED_VIEWS: usize = 64;

/// The clip and host views of one editor (see the module).
pub(crate) struct Views {
    // ---- dropped in declaration order: the host view, then its clip.
    host: View,
    clip: View,
    /// The app's root view (never owned), where the clip view goes back.
    parent: *mut c_void,
    /// Whether the clip view is in `parent` now.
    in_parent: Cell<bool>,
    /// Whether paints under `host` are timed.
    timed: Cell<bool>,
}

impl Views {
    /// Wrap the paints of the plugin's views (it may add views late, so
    /// each time it shows).
    fn time_paints(&self) {
        if !self.timed.get() {
            return;
        }
        for v in self.host.descendants(TIMED_VIEWS) {
            // SAFETY: a live subview of our live host view, main thread.
            unsafe { paint_timing::wrap_view(v) };
        }
    }
}

impl Surface for Views {
    const EMBEDDING: Option<Embedding> = Some(Embedding {
        vst3: c"NSView",
        clap: CLAP_WINDOW_API_COCOA,
    });

    /// The two frames, and the bounds size the host view scales from.
    type Placement = (Frames, (f64, f64));

    unsafe fn new(parent: *mut c_void, plugin: &Plugin) -> Result<Self, EditorError> {
        let (w, h) = plugin.size();
        // SAFETY: main thread (the caller's contract).
        let (host, clip) = unsafe { (View::new(w, h), View::new(w, h)) };
        clip.clip_to_bounds();
        host.set_autoresizes_subviews(false);
        // SAFETY: `clip` is live; `parent` is (the caller's contract).
        unsafe {
            host.add_to(clip.as_ptr());
            clip.add_to(parent);
        }
        host.set_hidden(false);
        Ok(Views {
            host,
            clip,
            parent,
            in_parent: Cell::new(true),
            timed: Cell::new(false),
        })
    }

    fn host(&self) -> *mut c_void {
        self.host.as_ptr()
    }

    fn attached(&self, _plugin: &Plugin) {
        self.time_paints();
    }

    /// AppKit's unit is the point: the size is the plugin's own.
    fn points(&self, plugin: &Plugin) -> (f64, f64) {
        plugin.size()
    }

    fn placement(
        &self,
        _plugin: &Plugin,
        natural: &Cell<(f64, f64)>,
        at: Rect,
        clip: Option<Rect>,
        window_height: f64,
    ) -> Option<Self::Placement> {
        Some((geometry::frames(at, clip, window_height)?, natural.get()))
    }

    fn apply(&self, (frames, size): Self::Placement) {
        self.clip.set_frame(frames.clip);
        self.host.set_frame(frames.view);
        self.host.set_bounds_size(size);
    }

    fn set_hidden(&self, hidden: bool) {
        self.clip.set_hidden(hidden);
        if hidden && self.in_parent.get() {
            self.clip.remove_from_superview();
            self.in_parent.set(false);
        } else if !hidden && !self.in_parent.get() {
            // SAFETY: the app's root view outlives the surface (`new`'s
            // contract).
            unsafe { self.clip.add_to(self.parent) };
            self.in_parent.set(true);
            self.time_paints();
        }
    }

    fn in_window(&self) -> bool {
        self.in_parent.get()
    }

    fn set_timing(&self, timing: &Arc<EditorTiming>) {
        paint_timing::register_host(self.host.as_ptr(), timing);
        self.timed.set(true);
    }

    fn presize(&self, size: (f64, f64)) {
        self.host.set_frame_size(size);
        self.host.set_bounds_size(size);
    }

    fn child_frame(&self) -> Option<Rect> {
        self.host.child_frame().map(|(r, _)| r)
    }

    /// In global points (what `screencapture -R` takes).
    fn screen_rect(&self) -> Option<Rect> {
        self.clip.screen_rect()
    }
}

impl Drop for Views {
    fn drop(&mut self) {
        paint_timing::unregister_host(self.host.as_ptr());
    }
}

/// Whether the app's window, whose root view is `parent`, can be seen.
///
/// # Safety
/// `parent` is a live NSView; main thread.
pub(crate) unsafe fn window_visible(parent: *mut c_void) -> bool {
    // SAFETY: the caller's contract.
    unsafe { appkit::window_of_view_visible(parent) }
}
