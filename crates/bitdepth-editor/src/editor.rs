//! [`Editor`]: a plugin's own editor in an app window, the same on every
//! platform. The plugin's half is [`Plugin`]; the platform's is its
//! [`Surface`].

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Instant;

use stave_vst3_sys::FUnknown;

use crate::plugin::{ClapGui, Plugin, Vst3View};
use crate::sizing::{Effect, Outcome, Sizing};
use crate::surface::{Embedding, Surface};
use crate::{EditorError, EditorTiming, Native, Rect};

/// A hosted plugin's own editor, embedded in an app window.
///
/// **One thread**, the one that owns the app's window (the main thread
/// on macOS, as AppKit and both plugin formats require; on Windows the
/// thread that pumps the window's messages): an `Editor` is not `Send`,
/// and every `open_*` must be called there.
///
/// **Teardown order**: dropping it detaches the plugin's view (VST3
/// `removed`, CLAP `destroy`), releases the editor's references, then
/// removes its native containers. Drop it *before* the plugin instance
/// (and, for a split plugin, its `Controller`) — the editor borrows
/// them.
pub struct Editor {
    // ---- dropped in declaration order: the plugin detaches from the
    // surface's host container before the surface goes.
    plugin: Plugin,
    surface: Native,
    /// The editor's size in points when shown whole.
    natural: Cell<(f64, f64)>,
    /// A resize of the plugin's own the app has not taken yet.
    resized: Cell<bool>,
    /// Whether it resizes to the space it is given (see [`crate::sizing`]).
    sizing: Cell<Sizing>,
    /// What the last `place` set: an unchanged placement makes no native
    /// call.
    placed: Cell<Option<<Native as Surface>::Placement>>,
    /// What the editor costs the main thread (see [`EditorTiming`]).
    timing: Arc<EditorTiming>,
}

impl Editor {
    /// Open a VST3 plugin's editor under `parent` (see [`parent_view`]).
    /// `owner` is the instance's edit controller, or a single-object
    /// component (which is its own controller): the live instance's,
    /// never a second one (it would edit a ghost).
    ///
    /// Where editors do not embed this is always
    /// [`EditorError::Unsupported`], and the plugin is not touched.
    ///
    /// # Safety
    /// `owner` is a live VST3 object and `parent` a live native parent
    /// (an NSView, an HWND, an X window id) of this thread, both
    /// outliving the editor.
    ///
    /// [`parent_view`]: crate::parent_view
    pub unsafe fn open_vst3(
        owner: *mut FUnknown,
        parent: *mut c_void,
    ) -> Result<Editor, EditorError> {
        // SAFETY: the caller's contract.
        unsafe { Self::open(parent, |_| Ok(Plugin::Vst3(Vst3View::create(owner)?))) }
    }

    /// Open a CLAP plugin's editor (its `clap.gui`, embedded through
    /// the platform's window API) under `parent` (see [`parent_view`]).
    /// A CLAP editor keeps its natural size: plugin-initiated resizes
    /// need the host's `clap.gui`, which stave-host does not offer yet.
    ///
    /// Where editors do not embed this is always
    /// [`EditorError::Unsupported`], and the plugin is not touched.
    ///
    /// # Safety
    /// `plugin` is a live, initialised CLAP plugin and `parent` a live
    /// native parent (an NSView, an HWND, an X window id) of this thread, both
    /// outliving the editor; the thread is the one the host calls the
    /// plugin's main thread.
    ///
    /// [`parent_view`]: crate::parent_view
    pub unsafe fn open_clap(
        plugin: *const clap_sys::plugin::clap_plugin,
        parent: *mut c_void,
    ) -> Result<Editor, EditorError> {
        // SAFETY: the caller's contract.
        unsafe {
            Self::open(parent, |embedding| {
                Ok(Plugin::Clap(ClapGui::create(plugin, embedding.clap)?))
            })
        }
    }

    /// The editor `create` makes, attached to a new surface under
    /// `parent`.
    ///
    /// # Safety
    /// `parent` is a live native parent of this thread that outlives
    /// the editor, and so does what `create`'s editor borrows.
    unsafe fn open(
        parent: *mut c_void,
        create: impl FnOnce(&Embedding) -> Result<Plugin, EditorError>,
    ) -> Result<Editor, EditorError> {
        let Some(embedding) = Native::EMBEDDING else {
            return Err(EditorError::Unsupported);
        };
        if parent.is_null() {
            return Err(EditorError::Null);
        }
        let began = Instant::now();
        let plugin = create(&embedding)?;
        // SAFETY: the caller's contract.
        let surface = unsafe { Native::new(parent, &plugin)? };
        // From here a failure drops the plugin's half before the surface.
        let mut editor = Editor {
            plugin,
            surface,
            natural: Cell::new((0.0, 0.0)),
            resized: Cell::new(false),
            sizing: Cell::new(Sizing::Untried),
            placed: Cell::new(None),
            timing: Arc::new(EditorTiming::default()),
        };
        editor.surface.set_timing(&editor.timing);
        // SAFETY: the surface's host container lives as long as the
        // editor, and goes after the plugin's half (field order).
        unsafe { editor.plugin.attach(editor.surface.host(), &embedding)? };
        editor.surface.attached(&editor.plugin);
        editor.natural.set(editor.surface.points(&editor.plugin));
        editor.timing.set_attached(editor.surface.in_window());
        editor.timing.add_host(began.elapsed());
        Ok(editor)
    }

    /// What the editor costs the main thread: its paints and the host's
    /// calls into it, and whether it is in the window now.
    pub fn timing(&self) -> &Arc<EditorTiming> {
        &self.timing
    }

    /// Whether the editor's views are in the window now (a hidden one is
    /// taken out of it).
    pub fn in_window(&self) -> bool {
        self.surface.in_window()
    }

    /// Take in a resize of the plugin's own.
    fn sync(&self) {
        if self.plugin.take_resized() {
            self.natural.set(self.surface.points(&self.plugin));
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

    /// Offer the editor `space` (points): one that resizes is resized to
    /// it (within its own limits) once per change of space; one that does
    /// not keeps its size, for the app to scale. Returns the size to lay
    /// out around, as [`size`](Self::size) then does.
    pub fn fit(&self, space: (f64, f64)) -> (f64, f64) {
        let began = Instant::now();
        let out = self.fit_inner(space);
        self.timing.add_host(began.elapsed());
        out
    }

    fn fit_inner(&self, space: (f64, f64)) -> (f64, f64) {
        self.sync();
        let sizing = self.sizing.get();
        if let Some(Effect::Resize(asked)) = sizing.want(space) {
            // The container takes the new size first, then the plugin.
            let took = self
                .plugin
                .constrain(f64::from(asked.0), f64::from(asked.1))
                .and_then(|size| {
                    self.surface.presize(size);
                    self.placed.set(None);
                    self.plugin.apply_size(size.0, size.1)
                });
            let outcome = match took {
                Some(took) => Outcome::Took(took),
                None => Outcome::Refused,
            };
            if let Outcome::Took(took) = outcome {
                self.natural.set(took);
            }
            self.sizing.set(sizing.settle(asked, outcome));
        }
        self.natural.get()
    }

    /// How the editor sizes, as last learned.
    pub fn sizing(&self) -> Sizing {
        self.sizing.get()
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
    /// `window_height` points tall (AppKit's origin is the bottom-left;
    /// on Windows the client area's height in pixels over this is the
    /// scale points are drawn at). Call it every frame.
    ///
    /// - `at` smaller than [`size`](Self::size) shows the editor that
    ///   much smaller, drawing and mouse together: macOS scales the
    ///   view; on Windows the plugin is asked to draw smaller, and one
    ///   that keeps its own scale is cut to `at`. [`fit_centered`]
    ///   computes the "fill a panel" rect.
    /// - Only the part of `at` inside `clip` shows: the rest is cut
    ///   away by a clipping container, so an editor scrolled half out
    ///   of a dock shows its visible half.
    /// - `visible == false`, or nothing inside `clip`, hides it (a CLAP
    ///   GUI is told `hide`, and `show` again when it reappears).
    ///
    /// The native view sits above everything the app draws: hide it
    /// while app UI (a popup, a palette) overlaps it.
    ///
    /// [`fit_centered`]: crate::fit_centered
    pub fn place(&self, at: Rect, clip: Option<Rect>, window_height: f64, visible: bool) {
        let began = Instant::now();
        self.place_inner(at, clip, window_height, visible);
        self.timing.set_attached(self.surface.in_window());
        self.timing.add_host(began.elapsed());
    }

    fn place_inner(&self, at: Rect, clip: Option<Rect>, window_height: f64, visible: bool) {
        self.sync();
        let placement = visible
            .then(|| {
                self.surface
                    .placement(&self.plugin, &self.natural, at, clip, window_height)
            })
            .flatten();
        let Some(placement) = placement else {
            // Hidden: also taken out of the window if it never showed.
            if self.placed.take().is_some() || self.surface.in_window() {
                self.surface.set_hidden(true);
            }
            self.plugin.set_shown(false);
            return;
        };
        if self.placed.get() != Some(placement) {
            // Placed, then shown: a Win32 window shows the moment it is
            // told to, so one shown first would appear where it last
            // was. (AppKit draws at the end of the event, so there the
            // order shows nothing; the plugin's view is told it is
            // unhidden once its frame is the placement's.)
            self.surface.apply(placement);
            if self.placed.get().is_none() {
                self.surface.set_hidden(false);
            }
            self.placed.set(Some(placement));
        }
        self.plugin.set_shown(true);
    }

    /// Where the plugin's own view sits inside its container (macOS, y
    /// up), for diagnosis.
    pub fn child_frame(&self) -> Option<Rect> {
        self.surface.child_frame()
    }

    /// The visible part of the editor on screen, from the primary
    /// display's top-left, in the platform's screen unit (points on
    /// macOS, what `screencapture -R` takes; device pixels on Windows);
    /// `None` while it isn't shown.
    pub fn screen_rect(&self) -> Option<Rect> {
        self.placed.get()?;
        self.surface.screen_rect()
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::{self, NonNull};

    use super::*;

    /// What cannot open is refused before the plugin is asked for
    /// anything: the handles here point at no plugin at all.
    #[test]
    fn an_editor_that_cannot_open_never_touches_the_plugin() {
        let owner = NonNull::<FUnknown>::dangling().as_ptr();
        let plugin = NonNull::<clap_sys::plugin::clap_plugin>::dangling()
            .as_ptr()
            .cast_const();
        let parent = NonNull::<c_void>::dangling().as_ptr();
        let open = |parent: *mut c_void| {
            // SAFETY: neither handle is used: every call below is
            // refused first (no parent, or a platform that embeds
            // nothing), which is what this test is for.
            unsafe {
                [
                    Editor::open_vst3(owner, parent).err(),
                    Editor::open_clap(plugin, parent).err(),
                ]
            }
        };
        let both = |e: EditorError| [Some(e.clone()), Some(e)];
        if Native::EMBEDDING.is_some() {
            assert_eq!(open(ptr::null_mut()), both(EditorError::Null));
        } else {
            assert_eq!(open(ptr::null_mut()), both(EditorError::Unsupported));
            assert_eq!(open(parent), both(EditorError::Unsupported));
        }
    }
}
