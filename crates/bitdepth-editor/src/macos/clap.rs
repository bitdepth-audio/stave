//! A CLAP editor through the plugin's `clap.gui` extension: `create`
//! (embedded, `cocoa`), `get_size`, `set_parent`, then `show`/`hide` as
//! it becomes visible, and `destroy` on teardown — before the plugin
//! instance goes (the [`Editor`](crate::Editor)'s owner keeps it alive
//! past it).
//!
//! Plugin-initiated resizes need the host side of `clap.gui`
//! (`request_resize`), which stave-host does not offer yet: a CLAP
//! editor keeps the size it opened at.

use std::cell::Cell;
use std::ptr;

use clap_sys::ext::gui::{
    clap_plugin_gui, clap_window, clap_window_handle, CLAP_EXT_GUI, CLAP_WINDOW_API_COCOA,
};
use clap_sys::plugin::clap_plugin;

use super::appkit::Id;
use crate::EditorError;

/// A plugin's created GUI (see the module).
pub(crate) struct ClapGui {
    plugin: *const clap_plugin,
    /// The plugin's `clap.gui`, alive as long as the plugin.
    gui: *const clap_plugin_gui,
    size: (f64, f64),
    shown: Cell<bool>,
}

/// The function `$gui.$name`, or `Refused` when the plugin left it null.
macro_rules! entry {
    ($gui:expr, $name:ident) => {
        $gui.$name.ok_or(EditorError::Refused {
            call: concat!("clap.gui.", stringify!($name)),
            result: 0,
        })
    };
}

impl ClapGui {
    /// Create `plugin`'s embedded `cocoa` GUI and read its size.
    ///
    /// # Safety
    /// `plugin` is a live, initialised CLAP plugin; main thread only
    /// (the thread the host's `thread-check` calls main).
    pub unsafe fn create(plugin: *const clap_plugin) -> Result<Self, EditorError> {
        if plugin.is_null() {
            return Err(EditorError::Null);
        }
        // SAFETY: the caller's live plugin; `get_extension` returns null
        // or the extension's struct, which lives as long as the plugin.
        let gui = unsafe {
            let get = (*plugin).get_extension.ok_or(EditorError::NoEditor)?;
            get(plugin, CLAP_EXT_GUI.as_ptr()).cast::<clap_plugin_gui>()
        };
        // SAFETY: as above: null or a live struct.
        let gui = unsafe { gui.as_ref() }.ok_or(EditorError::NoEditor)?;
        let api = CLAP_WINDOW_API_COCOA.as_ptr();
        // SAFETY: the plugin's own GUI calls, on the main thread, with
        // a nul-terminated API name.
        unsafe {
            if !entry!(gui, is_api_supported)?(plugin, api, false) {
                return Err(EditorError::NoCocoa);
            }
            if !entry!(gui, create)?(plugin, api, false) {
                return Err(EditorError::Refused {
                    call: "clap.gui.create",
                    result: 0,
                });
            }
        }
        // From here `Drop` destroys what `create` made.
        let mut editor = ClapGui {
            plugin,
            gui: ptr::from_ref(gui),
            size: (0.0, 0.0),
            shown: Cell::new(false),
        };
        let (mut w, mut h) = (0u32, 0u32);
        // SAFETY: the created GUI; valid out-params.
        let sized = unsafe { entry!(gui, get_size)?(plugin, &mut w, &mut h) };
        if !sized || w == 0 || h == 0 {
            return Err(EditorError::EmptySize);
        }
        editor.size = (f64::from(w), f64::from(h));
        Ok(editor)
    }

    fn gui(&self) -> &clap_plugin_gui {
        // SAFETY: the extension struct lives as long as the plugin,
        // which outlives this value (`create`'s contract).
        unsafe { &*self.gui }
    }

    /// Embed the GUI in `parent`.
    ///
    /// # Safety
    /// `parent` is a live NSView that outlives this value; main thread.
    pub unsafe fn attach(&self, parent: Id) -> Result<(), EditorError> {
        let window = clap_window {
            api: CLAP_WINDOW_API_COCOA.as_ptr(),
            specific: clap_window_handle { cocoa: parent },
        };
        // SAFETY: the created GUI; a `cocoa` window carrying the
        // caller's live NSView.
        let ok = unsafe { entry!(self.gui(), set_parent)?(self.plugin, &window) };
        ok.then_some(()).ok_or(EditorError::Refused {
            call: "clap.gui.set_parent",
            result: 0,
        })
    }

    /// Points, as `get_size` reported at open.
    pub fn size(&self) -> (f64, f64) {
        self.size
    }

    /// `show` / `hide` on a change, so a hidden GUI can stop drawing.
    pub fn set_shown(&self, shown: bool) {
        if self.shown.replace(shown) == shown {
            return;
        }
        let call = if shown {
            self.gui().show
        } else {
            self.gui().hide
        };
        if let Some(call) = call {
            // SAFETY: the created, parented GUI; main thread.
            unsafe { call(self.plugin) };
        }
    }
}

impl Drop for ClapGui {
    fn drop(&mut self) {
        self.set_shown(false);
        if let Some(destroy) = self.gui().destroy {
            // SAFETY: the GUI `create` made, destroyed once.
            unsafe { destroy(self.plugin) };
        }
    }
}
