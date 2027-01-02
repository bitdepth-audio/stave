//! A real plugin's editor in a real X11 window (Xvfb): the Tilt example's
//! library, hosted as a VST3 and as a CLAP through stave-host's split
//! `Controller`, as an app would, and embedded under a parent window
//! this test makes on its own connection. Every claim is read back from
//! the server's window tree.
//!
//! Each editor must: report a size; sit in a mapped plugin window inside
//! the host and clip windows under the parent; be cut to a clip rect;
//! draw smaller when placed smaller (Tilt takes a scale from its host);
//! live on the host's run loop (its timer and descriptor are entries on
//! stave-host's `main_loop`, serviced here as an app's frames would);
//! hide; and leave no window and no loop entry behind when closed, once
//! or twenty times.
//!
//! Without `DISPLAY` the tests pass vacuously, unless
//! `STAVE_REQUIRE_DISPLAY` is set:
//!
//! ```text
//! xvfb-run -a cargo test -p bitdepth-editor --test embed_x11
//! ```

#![cfg(all(unix, not(target_os = "macos")))]

mod support;

use std::time::{Duration, Instant};

use bitdepth_editor::{Editor, Rect};
use stave_host::config::HostConfig;
use stave_host::main_loop;
use stave_host::opened::Opened;
use stave_host::realtime::{Controller, EditorOwner, Processor};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, MapState, Window, WindowClass};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use support::tilt;

/// Which of Tilt's two formats a test hosts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Vst3,
    Clap,
}

/// Tilt, opened from its installed library and split as an engine does.
struct Hosted {
    _processor: Box<dyn Processor>,
    controller: Controller,
}

impl Hosted {
    fn open(format: Format, name: &str) -> Hosted {
        let installed = tilt::install_in_scratch(&format!("{format:?}-{name}"));
        let path = match format {
            Format::Vst3 => installed.vst3,
            Format::Clap => installed.clap,
        };
        let opened = Opened::open(&path, HostConfig::default())
            .unwrap_or_else(|e| panic!("{} does not open: {e}", path.display()));
        let (processor, controller) = opened.split();
        Hosted {
            _processor: processor,
            controller,
        }
    }

    /// The plugin's editor under `parent`.
    fn editor(&self, parent: &Parent) -> Editor {
        let owner = self
            .controller
            .editor_owner()
            .expect("a format with editors");
        let window = parent.window as usize as *mut std::ffi::c_void;
        // SAFETY: the controller (and the instance it borrows from) and
        // the parent window outlive the editor: every test drops the
        // editor first; this thread services the loop it registers on.
        unsafe {
            match owner {
                EditorOwner::Vst3(owner) => Editor::open_vst3(owner, window),
                EditorOwner::Clap(plugin) => Editor::open_clap(plugin, window),
            }
        }
        .expect("the editor opens")
    }
}

/// A top-level window standing in for the app's, on a connection of
/// the test's own.
struct Parent {
    conn: RustConnection,
    window: Window,
}

/// The app window's size in pixels; the tests place in points at
/// [`SCALE`] pixels per point.
const SIZE: (u16, u16) = (1600, 1000);
const SCALE: f64 = 1.0;

impl Parent {
    /// `None` without a display (the test passes vacuously).
    fn new() -> Option<Parent> {
        if std::env::var_os("DISPLAY").is_none() {
            assert!(
                std::env::var_os("STAVE_REQUIRE_DISPLAY").is_none(),
                "STAVE_REQUIRE_DISPLAY is set but DISPLAY is not"
            );
            eprintln!("no DISPLAY: the X11 embed test passes vacuously");
            return None;
        }
        // Xvfb resets when its last client leaves (the previous test's):
        // retry briefly while it does.
        let mut tries = 0u64;
        let (conn, screen) = loop {
            match x11rb::connect(None) {
                Ok(c) => break c,
                Err(e) if tries < 20 => {
                    tries += 1;
                    let _ = e;
                    std::thread::sleep(Duration::from_millis(50 * tries));
                }
                Err(e) => panic!("the X display: {e:?}"),
            }
        };
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().unwrap();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            SIZE.0,
            SIZE.1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new(),
        )
        .unwrap();
        conn.map_window(window).unwrap();
        conn.sync().unwrap();
        Some(Parent { conn, window })
    }

    /// The window's height in points.
    fn height(&self) -> f64 {
        f64::from(SIZE.1) / SCALE
    }

    fn children(&self, window: Window) -> Vec<Window> {
        self.conn
            .query_tree(window)
            .unwrap()
            .reply()
            .unwrap()
            .children
    }

    /// The clip, host and plugin windows: one chain under the parent.
    fn tree(&self) -> (Window, Window, Window) {
        let clip = self.children(self.window);
        assert_eq!(clip.len(), 1, "one clip window under the parent");
        let host = self.children(clip[0]);
        assert_eq!(host.len(), 1, "one host window in the clip");
        let plugin = self.children(host[0]);
        assert_eq!(plugin.len(), 1, "the plugin's window in the host");
        (clip[0], host[0], plugin[0])
    }

    /// `(x, y, w, h)` of `window` in its parent.
    fn placed(&self, window: Window) -> (i32, i32, i32, i32) {
        let g = self.conn.get_geometry(window).unwrap().reply().unwrap();
        (g.x.into(), g.y.into(), g.width.into(), g.height.into())
    }

    /// Mapped, and every ancestor up to the parent too.
    fn viewable(&self, window: Window) -> bool {
        let a = self
            .conn
            .get_window_attributes(window)
            .unwrap()
            .reply()
            .unwrap();
        a.map_state == MapState::VIEWABLE
    }

    fn mapped(&self, window: Window) -> bool {
        let a = self
            .conn
            .get_window_attributes(window)
            .unwrap()
            .reply()
            .unwrap();
        a.map_state != MapState::UNMAPPED
    }

    fn exists(&self, window: Window) -> bool {
        self.conn
            .get_window_attributes(window)
            .map(|c| c.reply().is_ok())
            .unwrap_or(false)
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.sync();
    }
}

fn px(points: f64) -> i32 {
    (points * SCALE).round() as i32
}

/// Service the loop as an app's frames would, for `time`; until `done`.
fn frames(time: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + time;
    while Instant::now() < end {
        main_loop::service(Instant::now());
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn embeds(format: Format) {
    let Some(parent) = Parent::new() else { return };
    let height = parent.height();
    let hosted = Hosted::open(format, "embeds");
    assert!(parent.children(parent.window).is_empty());

    let editor = hosted.editor(&parent);
    let (w, h) = editor.size();
    assert!(w > 0.0 && h > 0.0, "preferred size {w} × {h}");
    let (clip, host, plugin) = parent.tree();
    let natural = (px(w), px(h));
    println!("{format:?}: {w} × {h} points, {natural:?} pixels");
    assert_eq!(
        (parent.placed(plugin).2, parent.placed(plugin).3),
        natural,
        "the plugin's window is the size the plugin reports"
    );
    assert!(!parent.mapped(clip), "nothing shows before it is placed");
    assert_eq!(editor.screen_rect(), None, "not placed yet");
    assert_eq!(
        main_loop::counts(),
        (1, 1),
        "the plugin's repaint timer and display connection are on the loop"
    );

    // Placed whole.
    let at = Rect::new(10.0, 20.0, w, h);
    editor.place(at, None, height, true);
    assert!(parent.viewable(clip), "placed: the clip window shows");
    assert_eq!(
        parent.placed(clip),
        (px(10.0), px(20.0), natural.0, natural.1),
        "the clip window is the placement, in pixels"
    );
    assert_eq!(parent.placed(host), (0, 0, natural.0, natural.1));
    // The plugin maps its window from its own loop callbacks.
    assert!(
        frames(Duration::from_secs(5), || parent.viewable(plugin)),
        "the plugin's window never showed in 5 s of serviced frames"
    );
    let on_screen = editor.screen_rect().expect("placed in a window");
    assert_eq!((on_screen.w as i32, on_screen.h as i32), natural);
    assert_eq!(
        editor.child_frame().map(|r| (r.w as i32, r.h as i32)),
        Some(natural)
    );

    // Its left half scrolled out of a dock: the visible half shows, and
    // the plugin's window keeps its size behind the cut.
    let dock = Rect::new(10.0 + w / 2.0, 0.0, 2000.0, 2000.0);
    editor.place(at, Some(dock), height, true);
    let cut = px(10.0 + w / 2.0) - px(10.0);
    assert_eq!(
        parent.placed(clip),
        (px(10.0 + w / 2.0), px(20.0), natural.0 - cut, natural.1),
        "the clip window is the visible part"
    );
    assert_eq!(parent.placed(host), (-cut, 0, natural.0, natural.1));

    // Placed at half size: the host says the scale and the plugin draws
    // that much smaller, in a host window that follows it.
    editor.place(Rect::new(10.0, 20.0, w / 2.0, h / 2.0), None, height, true);
    let half = |p: &Parent| (p.placed(plugin).2, p.placed(plugin).3);
    assert!(
        frames(Duration::from_secs(5), || {
            let (hw, hh) = half(&parent);
            (hw - natural.0 / 2).abs() <= 1 && (hh - natural.1 / 2).abs() <= 1
        }),
        "placed at half size the plugin's window is {:?}, of {natural:?}",
        half(&parent)
    );
    assert_eq!(
        (parent.placed(host).2, parent.placed(host).3),
        (px(w / 2.0), px(h / 2.0))
    );
    assert_eq!(editor.size(), (w, h), "the natural size is what it was");
    editor.place(at, None, height, true);
    assert!(
        frames(Duration::from_secs(5), || half(&parent) == natural),
        "and its natural size again"
    );
    assert_eq!(editor.take_resize(), None, "the host's scale is no resize");

    // Hidden.
    editor.place(at, None, height, false);
    assert!(!parent.mapped(clip), "hidden: the clip window is unmapped");
    assert_eq!(editor.screen_rect(), None, "hidden");

    // Closed: the plugin's window and both of ours are gone, and so is
    // everything it had on the loop.
    drop(editor);
    parent.conn.sync().unwrap();
    assert!(
        parent.children(parent.window).is_empty(),
        "closing left windows under the parent"
    );
    for (window, what) in [(clip, "clip"), (host, "host"), (plugin, "plugin")] {
        assert!(!parent.exists(window), "the {what} window lives on");
    }
    assert_eq!(
        main_loop::counts(),
        (0, 0),
        "closing left entries on the loop"
    );
}

fn opens_and_closes_twenty_times(format: Format) {
    let Some(parent) = Parent::new() else { return };
    let hosted = Hosted::open(format, "twenty");
    let height = parent.height();
    for _ in 0..20 {
        let editor = hosted.editor(&parent);
        let (w, h) = editor.size();
        editor.place(Rect::new(0.0, 0.0, w, h), None, height, true);
        parent.tree();
        frames(Duration::from_millis(40), || false);
        drop(editor);
        parent.conn.sync().unwrap();
        assert!(parent.children(parent.window).is_empty());
        assert_eq!(main_loop::counts(), (0, 0));
    }
}

#[test]
fn a_vst3_editor_embeds_under_a_parent_window() {
    embeds(Format::Vst3);
}

#[test]
fn a_clap_editor_embeds_under_a_parent_window() {
    embeds(Format::Clap);
}

#[test]
fn a_vst3_editor_opens_and_closes_twenty_times_without_a_leak() {
    opens_and_closes_twenty_times(Format::Vst3);
}

#[test]
fn a_clap_editor_opens_and_closes_twenty_times_without_a_leak() {
    opens_and_closes_twenty_times(Format::Clap);
}
