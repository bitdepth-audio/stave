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
//! AppKit and both plugin formats pin all of it to the main thread.
//!
//! ```text
//! appkit.rs  the typed objc_msgSend calls; View, one owned NSView
//! ```

mod appkit;

use std::cell::Cell;
use std::ffi::c_void;

use clap_sys::ext::gui::CLAP_WINDOW_API_COCOA;

use self::appkit::View;
use crate::geometry::{self, Frames, Rect};
use crate::plugin::Plugin;
use crate::surface::{Embedding, Surface};
use crate::EditorError;

/// The clip and host views of one editor (see the module).
pub(crate) struct Views {
    // ---- dropped in declaration order: the host view, then its clip.
    host: View,
    clip: View,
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
        Ok(Views { host, clip })
    }

    fn host(&self) -> *mut c_void {
        self.host.as_ptr()
    }

    fn attached(&self, _plugin: &Plugin) {}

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
