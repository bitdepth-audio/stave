//! A real plugin's editor in a real Win32 window: the Tilt example's
//! library (built beside this test), hosted as a VST3 and as a CLAP
//! through stave-host's split `Controller`, as an app would, and
//! embedded under a parent window this test makes. Nothing here needs a
//! visible desktop: every claim is read back from the window tree, the
//! message queue and the plugin's own drawing (`WM_PRINTCLIENT`), so it
//! holds in a session nobody is logged in to.
//!
//! Each editor must: report a size; sit as a child window of that size
//! under the parent; be cut to a clip rect; draw smaller when placed
//! smaller, where the plugin takes a scale from its host; live on the
//! thread's message pump (its repaint timer fires, and a parameter the
//! host changes is repainted); hide; and leave no window behind when
//! closed, once or twenty times.

#![cfg(windows)]

mod support;

use std::time::{Duration, Instant};

use bitdepth_editor::{Editor, EditorError, Rect};
use stave_host::config::HostConfig;
use stave_host::opened::Opened;
use stave_host::realtime::{Block, Controller, EditorOwner, Processor};
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, MSG, WM_PAINT, WM_TIMER};

use support::tilt;
use support::win32::{drawn, placed, pump, shown, thread_windows, Parent};

/// Which of Tilt's two formats a test hosts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Vst3,
    Clap,
}

/// Tilt, opened from its installed library and split as an engine does.
struct Hosted {
    processor: Box<dyn Processor>,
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
            processor,
            controller,
        }
    }

    /// The plugin's editor under `parent`.
    fn editor(&self, parent: &Parent) -> Editor {
        let owner = self
            .controller
            .editor_owner()
            .expect("a format with editors");
        // SAFETY: the controller (and the instance it borrows from) and
        // the parent window outlive the editor: every test drops the
        // editor first; this is the thread that made the window.
        unsafe {
            match owner {
                EditorOwner::Vst3(owner) => Editor::open_vst3(owner, parent.0),
                EditorOwner::Clap(plugin) => Editor::open_clap(plugin, parent.0),
            }
        }
        .expect("the editor opens")
    }

    /// Set parameter `index` to `plain` the way an engine does: a change
    /// in the processor's next block, and the controller told.
    fn set(&mut self, index: u32, plain: f64) {
        let change = self
            .controller
            .change(0, index, plain)
            .expect("a writable parameter");
        let layout = self.processor.layout();
        let quiet = [0.0f32; 64];
        let ins: Vec<&[f32]> = (0..layout.inputs).map(|_| &quiet[..]).collect();
        let mut out = vec![[0.0f32; 64]; layout.outputs];
        let mut outs: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[..]).collect();
        self.processor
            .process(&ins, &mut outs, &Block::new(&[], &[change]));
        let normalized = self.controller.to_normalized(index, plain).unwrap();
        self.controller.sync(index, normalized);
    }
}

fn px(points: f64, scale: f64) -> i32 {
    (points * scale).round() as i32
}

fn embeds(format: Format) {
    let parent = Parent::new();
    let (scale, height) = (parent.scale(), parent.height());
    let mut hosted = Hosted::open(format, "embeds");
    assert!(parent.descendants().is_empty());

    let editor = hosted.editor(&parent);
    let (w, h) = editor.size();
    assert!(w > 0.0 && h > 0.0, "preferred size {w} × {h}");
    let (clip, host, plugin) = parent.tree();
    let natural = (px(w, scale), px(h, scale));
    println!("{format:?}: {w} × {h} points, {natural:?} pixels at {scale} px/pt");
    assert_eq!(
        (placed(plugin).2, placed(plugin).3),
        natural,
        "the plugin's window is the size the plugin reports"
    );
    assert_eq!(placed(plugin), placed(host), "the host window fits it");
    assert!(shown(host) && shown(plugin), "the plugin shows in its clip");
    assert!(!shown(clip), "nothing shows before it is placed");
    assert_eq!(editor.screen_rect(), None, "not placed yet");

    // Placed whole.
    let at = Rect::new(10.0, 20.0, w, h);
    editor.place(at, None, height, true);
    assert!(shown(clip), "placed: the clip container shows");
    assert_eq!(
        placed(clip),
        (px(10.0, scale), px(20.0, scale), natural.0, natural.1),
        "the clip container is the placement, in pixels"
    );
    assert_eq!(placed(host), (0, 0, natural.0, natural.1));
    let on_screen = editor.screen_rect().expect("placed in a window");
    assert_eq!((on_screen.w as i32, on_screen.h as i32), natural);

    // Its left half scrolled out of a dock: the visible half shows, and
    // the plugin's window keeps its size behind the cut.
    let dock = Rect::new(10.0 + w / 2.0, 0.0, 2000.0, 2000.0);
    editor.place(at, Some(dock), height, true);
    let cut = px(10.0 + w / 2.0, scale) - px(10.0, scale);
    assert_eq!(
        placed(clip),
        (
            px(10.0 + w / 2.0, scale),
            px(20.0, scale),
            natural.0 - cut,
            natural.1
        ),
        "the clip container is the visible part"
    );
    assert_eq!(placed(host), (-cut, 0, natural.0, natural.1));
    assert_eq!((placed(plugin).2, placed(plugin).3), natural);

    // Placed at half size: the host says the scale and the plugin draws
    // that much smaller, in a host window that follows it.
    editor.place(Rect::new(10.0, 20.0, w / 2.0, h / 2.0), None, height, true);
    let half = (placed(plugin).2, placed(plugin).3);
    assert!(
        (half.0 - natural.0 / 2).abs() <= 1 && (half.1 - natural.1 / 2).abs() <= 1,
        "placed at half size the plugin's window is {half:?}, of {natural:?}"
    );
    assert_eq!((placed(host).2, placed(host).3), half);
    assert_eq!(editor.size(), (w, h), "the natural size is what it was");
    editor.place(at, None, height, true);
    assert_eq!(
        (placed(plugin).2, placed(plugin).3),
        natural,
        "and its natural size again"
    );
    assert_eq!(placed(host), (0, 0, natural.0, natural.1));
    assert_eq!(editor.take_resize(), None, "the host's scale is no resize");

    // The plugin lives on this thread's messages: its repaint timer
    // arrives through the pump.
    assert!(
        pump(Duration::from_secs(5), |m| m.hwnd == plugin
            && m.message == WM_TIMER),
        "no WM_TIMER reached the plugin's window in 5 s of pumping"
    );
    // Let it settle: no repaint pending.
    let paints = |m: &MSG| m.hwnd == plugin && m.message == WM_PAINT;
    let settling = Instant::now();
    while pump(Duration::from_millis(300), paints) {
        assert!(
            settling.elapsed() < Duration::from_secs(10),
            "the face never stops repainting"
        );
    }
    let before = drawn(plugin);
    assert!(
        before.chunks_exact(4).any(|p| p[..3] != before[..3]),
        "the plugin draws a blank face"
    );
    assert_eq!(before, drawn(plugin), "a settled face draws the same twice");

    // A parameter the host changes shows on the face the plugin draws;
    // and where a desktop shows windows, the plugin's next timer asks
    // for the repaint itself.
    let tilt = hosted.controller.param_index("Tilt").expect("Tilt's Tilt");
    hosted.set(tilt, 6.0);
    if parent.on_a_desktop() {
        assert!(
            pump(Duration::from_secs(5), paints),
            "the plugin asked for no repaint after its parameter changed"
        );
    } else {
        println!(
            "no desktop in this session: windows are never painted, the repaint is not checked"
        );
        assert!(pump(Duration::from_secs(5), |m| m.hwnd == plugin
            && m.message == WM_TIMER));
    }
    assert_ne!(
        before,
        drawn(plugin),
        "the face does not show the changed parameter"
    );

    // Hidden.
    editor.place(at, None, height, false);
    assert!(!shown(clip), "hidden: the clip container does not show");
    assert_eq!(editor.screen_rect(), None, "hidden");

    // Closed: the plugin's window and both of ours are destroyed.
    drop(editor);
    assert!(
        parent.descendants().is_empty(),
        "closing left windows under the parent"
    );
    for (window, what) in [(clip, "clip"), (host, "host"), (plugin, "plugin")] {
        // SAFETY: a handle, live or not.
        assert_eq!(unsafe { IsWindow(window) }, 0, "the {what} window lives on");
    }
}

fn opens_and_closes_twenty_times(format: Format) {
    let parent = Parent::new();
    let hosted = Hosted::open(format, "twenty");
    let height = parent.height();
    let cycle = || {
        let editor = hosted.editor(&parent);
        let (w, h) = editor.size();
        editor.place(Rect::new(0.0, 0.0, w, h), None, height, true);
        parent.tree();
        pump(Duration::from_millis(40), |_| false);
        drop(editor);
        pump(Duration::from_millis(10), |_| false);
        assert!(parent.descendants().is_empty());
    };
    let empty = thread_windows();
    cycle();
    assert_eq!(
        thread_windows(),
        empty,
        "one open and close changed this thread's window count"
    );
    for _ in 0..20 {
        cycle();
    }
    assert_eq!(
        thread_windows(),
        empty,
        "twenty opens and closes changed this thread's window count"
    );
}

/// A window the system will not make is reported as the call that
/// failed with the system's error, and nothing is left of the editor.
fn is_refused_under_a_window_that_is_gone(format: Format) {
    let parent = Parent::new();
    let hosted = Hosted::open(format, "refused");
    let gone = Parent::new().0;
    assert!(!gone.is_null());
    let owner = hosted.controller.editor_owner().unwrap();
    // SAFETY: the controller outlives the call; `gone` is a handle of
    // this thread's that names no window any more.
    let refused = unsafe {
        match owner {
            EditorOwner::Vst3(owner) => Editor::open_vst3(owner, gone),
            EditorOwner::Clap(plugin) => Editor::open_clap(plugin, gone),
        }
    }
    .err();
    const ERROR_INVALID_WINDOW_HANDLE: i32 = 1400;
    assert_eq!(
        refused,
        Some(EditorError::Refused {
            call: "CreateWindowExW",
            result: ERROR_INVALID_WINDOW_HANDLE
        })
    );
    // The plugin's editor was let go: it opens under a live window.
    drop(hosted.editor(&parent));
    assert!(parent.descendants().is_empty());
}

#[test]
fn a_vst3_editor_is_refused_under_a_window_that_is_gone() {
    is_refused_under_a_window_that_is_gone(Format::Vst3);
}

#[test]
fn a_clap_editor_is_refused_under_a_window_that_is_gone() {
    is_refused_under_a_window_that_is_gone(Format::Clap);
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
fn a_vst3_editor_opens_and_closes_twenty_times_without_a_leaked_window() {
    opens_and_closes_twenty_times(Format::Vst3);
}

#[test]
fn a_clap_editor_opens_and_closes_twenty_times_without_a_leaked_window() {
    opens_and_closes_twenty_times(Format::Clap);
}
