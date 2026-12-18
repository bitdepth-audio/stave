//! The [`Surface`] where embedding is not built (Linux): there is none.
//! An X11 editor lives on the host's run loop (VST3 `IRunLoop`, CLAP
//! `timer-support` and `posix-fd-support`), which no host here offers
//! yet; [`Editor`](crate::Editor) is the same type, so apps build
//! everywhere and its `open_*` say [`EditorError::Unsupported`].

use std::cell::Cell;
use std::ffi::c_void;

use crate::plugin::Plugin;
use crate::surface::{Embedding, Surface};
use crate::{EditorError, Rect};

/// Never made: [`Surface::new`] refuses, so no [`Editor`](crate::Editor)
/// exists here. An ordinary (inhabited) type all the same, so the shared
/// editor code stays reachable to the compiler on every platform (an
/// uninhabited surface made all of it "unreachable" under Rust 1.100's
/// lints); each answer is "nothing to show".
pub(crate) struct Nowhere;

impl Surface for Nowhere {
    const EMBEDDING: Option<Embedding> = None;

    type Placement = ();

    unsafe fn new(_parent: *mut c_void, _plugin: &Plugin) -> Result<Self, EditorError> {
        Err(EditorError::Unsupported)
    }

    fn host(&self) -> *mut c_void {
        std::ptr::null_mut()
    }

    fn attached(&self, _plugin: &Plugin) {}

    fn points(&self, _plugin: &Plugin) -> (f64, f64) {
        (0.0, 0.0)
    }

    fn placement(
        &self,
        _plugin: &Plugin,
        _natural: &Cell<(f64, f64)>,
        _at: Rect,
        _clip: Option<Rect>,
        _window_height: f64,
    ) -> Option<()> {
        None
    }

    fn apply(&self, _placement: ()) {}

    fn set_hidden(&self, _hidden: bool) {}

    fn in_window(&self) -> bool {
        false
    }

    fn screen_rect(&self) -> Option<Rect> {
        None
    }
}
