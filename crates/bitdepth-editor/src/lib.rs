//! Embed hosted plugins' own editors — a VST3 `IPlugView`, a CLAP
//! `clap.gui` — inside an app window (eframe/egui), on macOS, Windows and
//! X11.
//!
//! The editor is a native child of the app's window (an NSView, an
//! HWND) over the app's surface; the app reserves a rect for it and
//! calls [`Editor::place`] every frame. Several editors can sit side by
//! side in a scrolling dock: `place` takes a clip rect, and the part
//! outside it is cut away (a clipping container), not drawn over the
//! app.
//!
//! ```ignore
//! // Once, after the plugin is up (stave-host's split Controller):
//! let parent = bitdepth_editor::parent_view(frame).unwrap(); // eframe::Frame
//! let editor = match controller.editor_owner() {
//!     // SAFETY: the controller (and the instance) outlive `editor`.
//!     Some(EditorOwner::Vst3(owner)) => unsafe { Editor::open_vst3(owner, parent) },
//!     Some(EditorOwner::Clap(plugin)) => unsafe { Editor::open_clap(plugin, parent) },
//!     None => return,
//! }?;
//! // Every frame, in App::update:
//! let (w, h) = editor.size();
//! let at = Rect::new(x, y, w, h); // where the layout put it
//! editor.place(at, Some(dock), ctx.screen_rect().height() as f64, true);
//! ```
//!
//! **Main thread only.** AppKit, a window's own thread on Windows, and
//! both plugin formats pin GUI calls to the main thread; [`Editor`] is
//! not `Send`.
//!
//! **Teardown.** Dropping an [`Editor`] detaches and releases the
//! plugin's view in spec order; drop it before the plugin instance.
//!
//! **X11 editors live on the host's run loop** (VST3 `IRunLoop`, CLAP
//! `timer-support` and `posix-fd-support`): stave-host's
//! `main_loop`, which the app services from its
//! UI thread (`main_loop::service` every frame, and a `Waker`). A
//! Wayland window has no X11 parent: there `parent_view` is `None`.
//! Elsewhere every `open_*` returns [`EditorError::Unsupported`].
//!
//! ```text
//! editor.rs       Editor: open, size, place, teardown order
//! timing.rs       EditorTiming: an editor's main-thread cost
//! plugin/         the format's half: a VST3 view, a CLAP GUI
//! surface.rs      Surface: the platform's half, one of
//!   macos/          Views: two NSViews
//!   windows/        ChildWindows: two child windows, and the scale
//!   x11/            X11Windows: two X windows, and the scale
//!   unsupported.rs  Nowhere: nothing embeds
//! geometry.rs     Rect, fit_centered, the placement and scale math
//! parent.rs       parent_view: the window's root NSView, HWND or X id
//! error.rs        EditorError
//! ```

mod editor;
mod error;
mod geometry;
mod parent;
mod plugin;
pub mod sizing;
mod surface;
mod timing;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "macos", windows, unix)))]
mod unsupported;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;

/// This platform's [`Surface`](surface::Surface).
#[cfg(target_os = "macos")]
type Native = macos::Views;
#[cfg(windows)]
type Native = windows::ChildWindows;
#[cfg(all(unix, not(target_os = "macos")))]
type Native = x11::X11Windows;
#[cfg(not(any(target_os = "macos", windows, unix)))]
type Native = unsupported::Nowhere;

pub use editor::Editor;
pub use error::EditorError;
pub use geometry::{fit_centered, Rect};
pub use parent::{on_wayland, parent_view, window_visible};
pub use timing::EditorTiming;
