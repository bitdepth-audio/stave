//! Embed hosted plugins' own editors — a VST3 `IPlugView`, a CLAP
//! `clap.gui` — inside an app window (eframe/egui), on macOS and Windows.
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
//! Elsewhere (Linux) every `open_*` returns
//! [`EditorError::Unsupported`]: an X11 editor lives on the host's run
//! loop (VST3 `IRunLoop`, CLAP `timer-support` and `posix-fd-support`),
//! which no host here offers yet.
//!
//! ```text
//! geometry.rs     Rect, fit_centered, and the clip/view placement math
//! parent.rs       parent_view: the window's root NSView, or its HWND
//! error.rs        EditorError
//! plugin/         the format's half: a VST3 view, a CLAP GUI
//! macos/          Editor: the NSViews
//! windows/        Editor: the child windows
//! unsupported.rs  Editor elsewhere: never opens
//! ```

mod error;
mod geometry;
mod parent;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", windows))]
mod plugin;
#[cfg(not(any(target_os = "macos", windows)))]
mod unsupported;
#[cfg(windows)]
mod windows;

pub use error::EditorError;
pub use geometry::{fit_centered, Rect};
#[cfg(target_os = "macos")]
pub use macos::Editor;
pub use parent::parent_view;
#[cfg(not(any(target_os = "macos", windows)))]
pub use unsupported::Editor;
#[cfg(windows)]
pub use windows::Editor;
