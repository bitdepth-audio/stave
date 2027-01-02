//! The plugin's half of an editor, the same on every platform: a VST3
//! `IPlugView` or a CLAP `clap.gui`, created, attached to a native
//! parent the platform's [`Surface`](crate::surface::Surface) owns, and
//! torn down in the format's order when dropped.
//!
//! Sizes are in the host's unit for the platform: points on macOS,
//! device pixels on Windows and X11 (both formats say so).
//!
//! ```text
//! vst3.rs      IEditController → IPlugView, and the host's IPlugFrame
//! run_loop.rs  the host's IRunLoop (Linux), on stave-host's main loop
//! clap.rs      clap.gui: create / set_parent / show / hide / destroy
//! ```

mod clap;
#[cfg(all(unix, not(target_os = "macos")))]
mod run_loop;
mod vst3;

use std::ffi::c_void;

pub(crate) use self::clap::ClapGui;
pub(crate) use self::vst3::Vst3View;
use crate::surface::Embedding;
use crate::EditorError;

/// A created editor of either format; dropping it detaches it from its
/// parent, so it goes before the parent does.
pub(crate) enum Plugin {
    Vst3(Vst3View),
    Clap(ClapGui),
}

impl Plugin {
    /// Attach the editor into `parent`, a native parent of the type
    /// `embedding` names.
    ///
    /// # Safety
    /// `parent` is a live native parent of that type which outlives
    /// this value; main thread.
    pub unsafe fn attach(
        &mut self,
        parent: *mut c_void,
        embedding: &Embedding,
    ) -> Result<(), EditorError> {
        // SAFETY: the caller's contract.
        unsafe {
            match self {
                Plugin::Vst3(v) => v.attach(parent, embedding.vst3),
                Plugin::Clap(c) => c.attach(parent),
            }
        }
    }

    /// Whether the plugin resized itself since the last call (VST3
    /// `IPlugFrame::resizeView`; a CLAP editor keeps its size).
    pub fn take_resized(&self) -> bool {
        match self {
            Plugin::Vst3(v) => v.take_resized(),
            Plugin::Clap(_) => false,
        }
    }

    /// Tell a CLAP GUI it is shown or hidden (a VST3 view follows its
    /// parent).
    pub fn set_shown(&self, shown: bool) {
        if let Plugin::Clap(gui) = self {
            gui.set_shown(shown);
        }
    }
}

/// What a surface asks. Not every surface asks all of it: only one
/// that places editors in device pixels says a scale, and the one where
/// nothing embeds asks nothing.
#[allow(dead_code)]
impl Plugin {
    /// The editor's size now, in the host's unit.
    pub fn size(&self) -> (f64, f64) {
        match self {
            Plugin::Vst3(v) => v.size(),
            Plugin::Clap(c) => c.size(),
        }
    }

    /// Ask the plugin to draw at `scale` device pixels per point (VST3
    /// `IPlugViewContentScaleSupport`, CLAP `set_scale`). False when it
    /// has no such call or refuses: it keeps its own scale.
    pub fn set_scale(&self, scale: f64) -> bool {
        match self {
            Plugin::Vst3(v) => v.set_scale(scale),
            Plugin::Clap(c) => c.set_scale(scale),
        }
    }

    /// Resize the editor to about `w` × `h` in the host's unit, if it can
    /// resize; the size it took (within its own limits), else `None`.
    pub fn resize_to(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        match self {
            Plugin::Vst3(v) => v.resize_to(w, h),
            Plugin::Clap(c) => c.resize_to(w, h),
        }
    }

    /// The size the editor would take for about `w` × `h`; `None` when
    /// it cannot resize.
    pub fn constrain(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        match self {
            Plugin::Vst3(v) => v.constrain(w, h),
            Plugin::Clap(c) => c.constrain(w, h),
        }
    }

    /// Resize to a size [`constrain`](Self::constrain) returned.
    pub fn apply_size(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        match self {
            Plugin::Vst3(v) => v.apply_size(w, h),
            Plugin::Clap(c) => c.apply_size(w, h),
        }
    }

    /// Read the size again from the plugin (it may follow a scale or the
    /// parent it was attached to). False when it reports none.
    pub fn measure(&self) -> bool {
        match self {
            Plugin::Vst3(v) => v.measure(),
            Plugin::Clap(c) => c.measure(),
        }
    }
}
