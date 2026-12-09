//! [`Editor`] where embedding is not built (Linux): never opens. An X11
//! editor lives on the host's run loop, which no host here offers yet;
//! the API is the same, so apps build everywhere and show no editor.

use std::ffi::c_void;

use stave_vst3_sys::FUnknown;

use crate::{EditorError, Rect};

/// Never constructed here (see the macOS docs for the API).
pub struct Editor {
    _never: std::convert::Infallible,
    /// Not `Send`, as where it opens.
    _main_thread: std::marker::PhantomData<*mut ()>,
}

impl Editor {
    /// Always [`EditorError::Unsupported`].
    ///
    /// # Safety
    /// None needed; the contract matches macOS's.
    pub unsafe fn open_vst3(
        _owner: *mut FUnknown,
        _parent: *mut c_void,
    ) -> Result<Editor, EditorError> {
        Err(EditorError::Unsupported)
    }

    /// Always [`EditorError::Unsupported`].
    ///
    /// # Safety
    /// None needed; the contract matches macOS's.
    pub unsafe fn open_clap(
        _plugin: *const clap_sys::plugin::clap_plugin,
        _parent: *mut c_void,
    ) -> Result<Editor, EditorError> {
        Err(EditorError::Unsupported)
    }

    pub fn size(&self) -> (f64, f64) {
        match self._never {}
    }

    pub fn take_resize(&self) -> Option<(f64, f64)> {
        match self._never {}
    }

    pub fn place(&self, _at: Rect, _clip: Option<Rect>, _window_height: f64, _visible: bool) {
        match self._never {}
    }

    pub fn screen_rect(&self) -> Option<Rect> {
        match self._never {}
    }
}
