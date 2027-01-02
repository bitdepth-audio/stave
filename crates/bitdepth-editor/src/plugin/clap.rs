//! A CLAP editor through the plugin's `clap.gui` extension: `create`
//! (embedded, through the platform's window API), `get_size`,
//! `set_parent`, then `show`/`hide` as
//! it becomes visible, and `destroy` on teardown — before the plugin
//! instance goes (the [`Editor`](crate::Editor)'s owner keeps it alive
//! past it).
//!
//! On X11 the GUI lives on stave-host's run loop: the plugin registers
//! its timer and descriptor with the host (`timer-support`,
//! `posix-fd-support`) in `set_parent`, and drops them in `destroy`;
//! whatever it leaves goes with the instance.
//!
//! Plugin-initiated resizes need the host side of `clap.gui`
//! (`request_resize`), which stave-host does not offer yet: a CLAP
//! editor's size changes only with the scale its host says.

use std::cell::Cell;
use std::ffi::{c_void, CStr};
use std::ptr;

use clap_sys::ext::gui::{clap_plugin_gui, clap_window, clap_window_handle, CLAP_EXT_GUI};
use clap_sys::plugin::clap_plugin;

use crate::EditorError;

/// A plugin's created GUI (see the module).
pub(crate) struct ClapGui {
    plugin: *const clap_plugin,
    /// The plugin's `clap.gui`, alive as long as the plugin.
    gui: *const clap_plugin_gui,
    /// The window API the GUI was created for.
    api: &'static CStr,
    size: Cell<(f64, f64)>,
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
    /// Create `plugin`'s GUI, embedded through window API `api`
    /// (`CLAP_WINDOW_API_COCOA`, `CLAP_WINDOW_API_WIN32`), and read its
    /// size.
    ///
    /// # Safety
    /// `plugin` is a live, initialised CLAP plugin; main thread only
    /// (the thread the host's `thread-check` calls main).
    pub unsafe fn create(
        plugin: *const clap_plugin,
        api: &'static CStr,
    ) -> Result<Self, EditorError> {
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
        // SAFETY: the plugin's own GUI calls, on the main thread, with
        // a nul-terminated API name.
        unsafe {
            if !entry!(gui, is_api_supported)?(plugin, api.as_ptr(), false) {
                return Err(EditorError::NoEmbedding);
            }
            if !entry!(gui, create)?(plugin, api.as_ptr(), false) {
                return Err(EditorError::Refused {
                    call: "clap.gui.create",
                    result: 0,
                });
            }
        }
        // From here `Drop` destroys what `create` made.
        let editor = ClapGui {
            plugin,
            gui: ptr::from_ref(gui),
            api,
            size: Cell::new((0.0, 0.0)),
            shown: Cell::new(false),
        };
        if !editor.measure() {
            return Err(EditorError::EmptySize);
        }
        Ok(editor)
    }

    fn gui(&self) -> &clap_plugin_gui {
        // SAFETY: the extension struct lives as long as the plugin,
        // which outlives this value (`create`'s contract).
        unsafe { &*self.gui }
    }

    /// The size the GUI reports now, kept as the editor's size. False
    /// (and the size kept) when it reports none.
    pub fn measure(&self) -> bool {
        let Some(get_size) = self.gui().get_size else {
            return false;
        };
        let (mut w, mut h) = (0u32, 0u32);
        // SAFETY: the created GUI; valid out-params; main thread.
        let sized = unsafe { get_size(self.plugin, &mut w, &mut h) };
        if !sized || w == 0 || h == 0 {
            return false;
        }
        self.size.set((f64::from(w), f64::from(h)));
        true
    }

    /// Embed the GUI in `parent`.
    ///
    /// # Safety
    /// `parent` is a live native parent of the API the GUI was created
    /// for (an NSView for `cocoa`, an HWND for `win32`, a window id for
    /// `x11`), which outlives
    /// this value; main thread.
    pub unsafe fn attach(&self, parent: *mut c_void) -> Result<(), EditorError> {
        let specific = if self.api == clap_sys::ext::gui::CLAP_WINDOW_API_X11 {
            // An X window id, carried as the pointer's value.
            clap_window_handle {
                x11: parent as usize as _,
            }
        } else {
            // Every handle that is a pointer shares the union's `ptr`.
            clap_window_handle { ptr: parent }
        };
        let window = clap_window {
            api: self.api.as_ptr(),
            specific,
        };
        // SAFETY: the created GUI; the caller's live parent.
        let ok = unsafe { entry!(self.gui(), set_parent)?(self.plugin, &window) };
        ok.then_some(()).ok_or(EditorError::Refused {
            call: "clap.gui.set_parent",
            result: 0,
        })
    }

    /// The host's unit, as `get_size` last reported.
    pub fn size(&self) -> (f64, f64) {
        self.size.get()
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

impl ClapGui {
    /// Ask the GUI to draw at `scale` device pixels per point
    /// (`set_scale`) and take the size it then reports. False when it
    /// refuses (a GUI that reads the system's scale itself).
    pub fn set_scale(&self, scale: f64) -> bool {
        let Some(set_scale) = self.gui().set_scale else {
            return false;
        };
        // SAFETY: the created GUI; main thread.
        if !unsafe { set_scale(self.plugin, scale) } {
            return false;
        }
        self.measure();
        true
    }
}

impl ClapGui {
    /// Resize the GUI to about `w` × `h` (`can_resize`, `adjust_size`,
    /// `set_size`) and keep the size it takes. `None` when it cannot.
    pub fn resize_to(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        let (cw, ch) = self.constrain(w, h)?;
        self.apply_size(cw, ch)
    }

    /// The size the GUI would take for about `w` × `h`, without resizing.
    pub fn constrain(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        let gui = self.gui();
        let (Some(can), Some(_)) = (gui.can_resize, gui.set_size) else {
            return None;
        };
        // SAFETY: the created GUI; main thread.
        if !unsafe { can(self.plugin) } {
            return None;
        }
        let (mut cw, mut ch) = (w.round().max(1.0) as u32, h.round().max(1.0) as u32);
        if let Some(adjust) = gui.adjust_size {
            // SAFETY: as above; valid in/out params.
            unsafe { adjust(self.plugin, &mut cw, &mut ch) };
        }
        if cw == 0 || ch == 0 {
            return None;
        }
        Some((f64::from(cw), f64::from(ch)))
    }

    /// Resize the GUI to `w` × `h` (a size [`constrain`](Self::constrain)
    /// returned) and keep it.
    pub fn apply_size(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        let set = self.gui().set_size?;
        let (cw, ch) = (w.round() as u32, h.round() as u32);
        // SAFETY: the created GUI; main thread.
        if !unsafe { set(self.plugin, cw, ch) } {
            return None;
        }
        self.size.set((f64::from(cw), f64::from(ch)));
        Some((f64::from(cw), f64::from(ch)))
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
