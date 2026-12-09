//! The [`Surface`] where embedding is not built (Linux): there is none.
//! An X11 editor lives on the host's run loop (VST3 `IRunLoop`, CLAP
//! `timer-support` and `posix-fd-support`), which no host here offers
//! yet; [`Editor`](crate::Editor) is the same type, so apps build
//! everywhere and its `open_*` say [`EditorError::Unsupported`].

use std::cell::Cell;
use std::convert::Infallible;
use std::ffi::c_void;

use crate::plugin::Plugin;
use crate::surface::{Embedding, Surface};
use crate::{EditorError, Rect};

/// Never made.
pub(crate) struct Nowhere(Infallible);

impl Surface for Nowhere {
    const EMBEDDING: Option<Embedding> = None;

    type Placement = Infallible;

    unsafe fn new(_parent: *mut c_void, _plugin: &Plugin) -> Result<Self, EditorError> {
        Err(EditorError::Unsupported)
    }

    fn host(&self) -> *mut c_void {
        match self.0 {}
    }

    fn attached(&self, _plugin: &Plugin) {
        match self.0 {}
    }

    fn points(&self, _plugin: &Plugin) -> (f64, f64) {
        match self.0 {}
    }

    fn placement(
        &self,
        _plugin: &Plugin,
        _natural: &Cell<(f64, f64)>,
        _at: Rect,
        _clip: Option<Rect>,
        _window_height: f64,
    ) -> Option<Infallible> {
        match self.0 {}
    }

    fn apply(&self, placement: Infallible) {
        match placement {}
    }

    fn set_hidden(&self, _hidden: bool) {
        match self.0 {}
    }

    fn screen_rect(&self) -> Option<Rect> {
        match self.0 {}
    }
}
