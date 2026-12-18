//! What an [`Editor`](crate::Editor) needs of the platform: the two
//! native containers a plugin's editor sits in (a clip container in the
//! app's window, and inside it the host container the plugin attaches
//! to), and how a placement in the app's points becomes their frames.
//! Each platform has one [`Surface`]; `lib.rs` picks it.

use std::cell::Cell;
use std::ffi::{c_void, CStr};

use crate::plugin::Plugin;
use crate::{EditorError, Rect};

/// How a plugin's editor embeds on a platform.
pub(crate) struct Embedding {
    /// The parent's type a VST3 view attaches to (`kPlatformType…`).
    pub vst3: &'static CStr,
    /// The window API a CLAP GUI embeds through (`CLAP_WINDOW_API_…`).
    pub clap: &'static CStr,
}

/// A platform's containers for one editor. Dropping it removes them, so
/// the plugin's editor goes first.
pub(crate) trait Surface: Sized {
    /// How editors embed here; `None` where none does, and there no
    /// plugin is asked for an editor.
    const EMBEDDING: Option<Embedding>;

    /// What one placement sets: an equal placement touches nothing
    /// native.
    type Placement: Copy + PartialEq;

    /// The containers for `plugin`'s created editor, not yet attached,
    /// under `parent`; nothing of them shows until it is placed.
    ///
    /// # Safety
    /// `parent` is a live native parent of this platform's type (an
    /// NSView, an HWND) that outlives the surface; called on the thread
    /// that owns it.
    unsafe fn new(parent: *mut c_void, plugin: &Plugin) -> Result<Self, EditorError>;

    /// The native parent the plugin's editor attaches to, alive as long
    /// as the surface.
    fn host(&self) -> *mut c_void;

    /// `plugin`'s editor was attached to [`host`](Self::host).
    fn attached(&self, plugin: &Plugin);

    /// The size of `plugin`'s editor in points.
    fn points(&self, plugin: &Plugin) -> (f64, f64);

    /// What to set to show the editor, `natural` points large, at `at`,
    /// cut to `clip` (`None`: uncut), in a window `window_height` points
    /// tall; `None` when nothing of it shows. Where the plugin draws to
    /// a scale, this settles the scale (and `natural` follows a plugin
    /// that keeps its own).
    fn placement(
        &self,
        plugin: &Plugin,
        natural: &Cell<(f64, f64)>,
        at: Rect,
        clip: Option<Rect>,
        window_height: f64,
    ) -> Option<Self::Placement>;

    /// Put the containers where `placement` says.
    fn apply(&self, placement: Self::Placement);

    /// Hide or show the clip container (and with it the editor). Where
    /// the platform allows, a hidden editor is taken out of the window
    /// altogether, so it neither draws nor runs window-driven timers.
    fn set_hidden(&self, hidden: bool);

    /// Whether the editor's containers are in the window now.
    fn in_window(&self) -> bool;

    /// Time the editor's paints into `timing` (where the platform can).
    fn set_timing(&self, _timing: &std::sync::Arc<crate::EditorTiming>) {}

    /// Size the host container to `size` before the plugin is resized to
    /// it: plugins that follow their parent's frame (Melodyne) and also
    /// take `onSize` would otherwise apply the change twice.
    fn presize(&self, _size: (f64, f64)) {}

    /// Where the plugin's own view sits in the host container, for
    /// diagnosis (`None` where the platform cannot say).
    fn child_frame(&self) -> Option<Rect> {
        None
    }

    /// The clip container on screen, from the primary display's
    /// top-left, in the platform's screen unit.
    fn screen_rect(&self) -> Option<Rect>;
}
