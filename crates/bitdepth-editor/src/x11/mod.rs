//! The [`Surface`] on X11: the plugin's window inside two child windows
//! this crate owns, children of the app's window, the same tree as on
//! Windows:
//!
//! ```text
//! the app's window (winit's X window)
//! └─ clip   the visible part of the placement; X clips its children
//!    └─ host  the plugin's size, offset by what is cut away
//!       └─ the plugin's own window (on the plugin's own connection)
//! ```
//!
//! The windows are made on a connection of this surface's own to the
//! app's display (`DISPLAY`). X places windows in device pixels and
//! has no per-window scale, so as on Windows an editor shown smaller is
//! drawn smaller by the plugin when it takes a scale from its host
//! (VST3 `IPlugViewContentScaleSupport`, CLAP `set_scale`), and is cut
//! to the placement when it keeps its own ([`geometry::rescale`]).
//!
//! The plugin's window lives on the host's run loop, not on messages:
//! the app services stave-host's [`main_loop`] (the plugin's timer and
//! its connection's descriptor).
//!
//! X errors on this connection (a `BadWindow` once a plugin destroyed
//! its own window) are read and dropped, never fatal.
//!
//! [`main_loop`]: stave_host::main_loop

use std::cell::Cell;
use std::ffi::c_void;

use clap_sys::ext::gui::CLAP_WINDOW_API_X11;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, Window as Xid, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::geometry::{self, PixelRect, Rect, Rescale, Scaling};
use crate::plugin::Plugin;
use crate::surface::{Embedding, Surface};
use crate::EditorError;

/// The clip and host windows of one editor (see the module), and the
/// scale its plugin draws at.
pub(crate) struct X11Windows {
    conn: RustConnection,
    clip: Xid,
    host: Xid,
    /// The app's window (never owned).
    parent: Xid,
    scaling: Scaling,
    /// The device pixels per point the plugin draws at now.
    drawn: Cell<f64>,
    /// Whether the clip window is mapped.
    shown: Cell<bool>,
}

/// The X request `call` failed (or the connection did).
fn refused(call: &'static str) -> impl Fn(x11rb::errors::ReplyOrIdError) -> EditorError {
    move |_| EditorError::Refused { call, result: 0 }
}

impl X11Windows {
    /// Send what is queued and wait until the server has done it (a
    /// change is in the window once the call returns), then drop the
    /// errors it raised (this connection asks for no events: only
    /// errors arrive). Only a change of placement or visibility gets
    /// here, not every frame.
    fn flush(&self) {
        let _ = self.conn.sync();
        while let Ok(Some(_)) = self.conn.poll_for_event() {}
    }

    fn configure(&self, window: Xid, r: PixelRect) {
        let aux = ConfigureWindowAux::new()
            .x(r.x)
            .y(r.y)
            .width(r.w.max(1) as u32)
            .height(r.h.max(1) as u32);
        let _ = self.conn.configure_window(window, &aux);
    }

    /// The app window's height in device pixels; `None` when X cannot
    /// say (the window is gone).
    fn parent_height(&self) -> Option<i32> {
        let g = self.conn.get_geometry(self.parent).ok()?.reply().ok()?;
        Some(i32::from(g.height))
    }
}

impl Surface for X11Windows {
    const EMBEDDING: Option<Embedding> = Some(Embedding {
        vst3: c"X11EmbedWindowID",
        clap: CLAP_WINDOW_API_X11,
    });

    type Placement = geometry::Windows;

    /// The plugin is first told scale 1 (X says none per window): one
    /// that takes it draws at the scale each placement says.
    unsafe fn new(parent: *mut c_void, plugin: &Plugin) -> Result<Self, EditorError> {
        let parent = u32::try_from(parent as usize).map_err(|_| EditorError::Null)?;
        let scaling = Scaling::of(plugin.set_scale(1.0));
        let (w, h) = plugin.size();
        let (w, h) = ((w as u32).max(1), (h as u32).max(1));
        let (conn, _) = x11rb::connect(None).map_err(|_| EditorError::Refused {
            call: "connect to the X display",
            result: 0,
        })?;
        let clip = conn.generate_id().map_err(refused("XGenerateID"))?;
        let host = conn.generate_id().map_err(refused("XGenerateID"))?;
        let make = |conn: &RustConnection, id: Xid, under: Xid| {
            conn.create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                id,
                under,
                0,
                0,
                w as u16,
                h as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )?
            .check()
        };
        make(&conn, clip, parent).map_err(|_| EditorError::Refused {
            call: "XCreateWindow (clip)",
            result: 0,
        })?;
        let surface = X11Windows {
            conn,
            clip,
            host,
            parent,
            scaling,
            drawn: Cell::new(1.0),
            shown: Cell::new(false),
        };
        // From here `Drop` destroys what was made.
        make(&surface.conn, host, clip).map_err(|_| EditorError::Refused {
            call: "XCreateWindow (host)",
            result: 0,
        })?;
        // The host shows inside its clip, which shows once placed.
        let _ = surface.conn.map_window(host);
        surface.flush();
        Ok(surface)
    }

    /// The host window's id, as the pointer's value (what both formats
    /// take for an X11 parent).
    fn host(&self) -> *mut c_void {
        self.host as usize as *mut c_void
    }

    /// A plugin may settle its size only once it has a parent.
    fn attached(&self, plugin: &Plugin) {
        plugin.measure();
    }

    /// The plugin's pixels, at the scale it draws them at.
    fn points(&self, plugin: &Plugin) -> (f64, f64) {
        let ((w, h), drawn) = (plugin.size(), self.drawn.get());
        (w / drawn, h / drawn)
    }

    fn placement(
        &self,
        plugin: &Plugin,
        natural: &Cell<(f64, f64)>,
        at: Rect,
        clip: Option<Rect>,
        window_height: f64,
    ) -> Option<Self::Placement> {
        let scale = geometry::display_scale(self.parent_height()?, window_height)?;
        let rescale = geometry::rescale(
            self.scaling,
            scale,
            at.w,
            natural.get().0,
            self.drawn.get(),
            plugin.size(),
        );
        match rescale {
            Rescale::Keep => {}
            Rescale::Ask(fit) => {
                if plugin.set_scale(fit) {
                    self.drawn.set(fit);
                }
            }
            Rescale::Follow {
                drawn,
                natural: points,
            } => {
                self.drawn.set(drawn);
                natural.set(points);
            }
        }
        let (w, h) = plugin.size();
        geometry::windows(at, clip, scale, (w as i32, h as i32))
    }

    fn apply(&self, windows: Self::Placement) {
        self.configure(self.clip, windows.clip);
        self.configure(self.host, windows.view);
        self.flush();
    }

    fn set_hidden(&self, hidden: bool) {
        let _ = if hidden {
            self.conn.unmap_window(self.clip)
        } else {
            self.conn.map_window(self.clip)
        };
        self.shown.set(!hidden);
        self.flush();
    }

    fn in_window(&self) -> bool {
        self.shown.get()
    }

    /// Where the plugin's window sits in the host window.
    fn child_frame(&self) -> Option<Rect> {
        let tree = self.conn.query_tree(self.host).ok()?.reply().ok()?;
        let child = *tree.children.first()?;
        let g = self.conn.get_geometry(child).ok()?.reply().ok()?;
        Some(Rect::new(
            g.x.into(),
            g.y.into(),
            g.width.into(),
            g.height.into(),
        ))
    }

    /// In device pixels, from the root window's top-left.
    fn screen_rect(&self) -> Option<Rect> {
        let g = self.conn.get_geometry(self.clip).ok()?.reply().ok()?;
        let at = self
            .conn
            .translate_coordinates(self.clip, g.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect::new(
            at.dst_x.into(),
            at.dst_y.into(),
            g.width.into(),
            g.height.into(),
        ))
    }
}

impl Drop for X11Windows {
    /// The plugin's half went first (field order in the editor): only
    /// this crate's windows are left, and the clip takes its host along.
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.clip);
        let _ = self.conn.sync();
    }
}
