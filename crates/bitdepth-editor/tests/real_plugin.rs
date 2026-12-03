//! Real installed plugins' editors in a real (offscreen, never shown)
//! AppKit window: opened through stave-host's split `Controller`, as
//! an app would, each must report a non-zero preferred size, place,
//! clip, hide and tear down cleanly.
//!
//! Ignored by default (it needs the installed plugins and AppKit):
//!
//! ```text
//! cargo test -p bitdepth-editor --test real_plugin -- --ignored
//! ```
//!
//! AppKit is main-thread only and libtest runs every test on a spawned
//! thread, so this file is its own harness. It answers libtest's
//! `--list` (listing its tests only under `--ignored`, as libtest does
//! for ignored tests) so cargo-nextest runs it the same way.

#[cfg(target_os = "macos")]
mod real {
    use std::ffi::c_void;
    use std::path::PathBuf;

    use bitdepth_editor::{Editor, Rect};
    use stave_host::config::HostConfig;
    use stave_host::opened::Opened;
    use stave_host::realtime::EditorOwner;

    type Id = *mut c_void;
    type Sel = *const c_void;
    extern "C" {
        fn objc_msgSend();
        fn sel_registerName(name: *const std::ffi::c_char) -> Sel;
        fn objc_getClass(name: *const std::ffi::c_char) -> Id;
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect([f64; 4]);

    /// An offscreen borderless window's content view, made once.
    fn parent() -> Id {
        // SAFETY: objc_msgSend cast to each message's exact signature
        // (`NSUInteger` is `usize`, `BOOL` a byte); the main thread
        // (this harness's `main`). The window is kept for the process.
        unsafe {
            let send: unsafe extern "C" fn(Id, Sel) -> Id =
                std::mem::transmute(objc_msgSend as *const ());
            let init: unsafe extern "C" fn(Id, Sel, CGRect, usize, usize, bool) -> Id =
                std::mem::transmute(objc_msgSend as *const ());
            let sel = |s: &std::ffi::CStr| sel_registerName(s.as_ptr());
            send(
                objc_getClass(c"NSApplication".as_ptr()),
                sel(c"sharedApplication"),
            );
            let raw = send(objc_getClass(c"NSWindow".as_ptr()), sel(c"alloc"));
            // Borderless (0), buffered (2), not deferred.
            let window = init(
                raw,
                sel(c"initWithContentRect:styleMask:backing:defer:"),
                CGRect([0.0, 0.0, 1600.0, 1000.0]),
                0,
                2,
                false,
            );
            assert!(!window.is_null());
            send(window, sel(c"contentView"))
        }
    }

    fn plugin(name: &str) -> PathBuf {
        let home = std::env::var_os("HOME").map(PathBuf::from).expect("HOME");
        home.join("Library/Audio/Plug-Ins").join(name)
    }

    /// Open `bundle` split (as an engine would), embed its editor, and
    /// check it sizes, places, clips and tears down.
    fn embeds(bundle: &str) {
        let path = plugin(bundle);
        assert!(path.exists(), "{} is not installed", path.display());
        let opened = Opened::open(&path, HostConfig::default()).expect("the plugin opens");
        let (processor, controller) = opened.split();
        let parent = parent();
        // SAFETY: the controller (and the instance it borrows from) and
        // the window outlive `editor`, dropped first below; main thread.
        let editor = unsafe {
            match controller
                .editor_owner()
                .expect("a plugin format with editors")
            {
                EditorOwner::Vst3(owner) => Editor::open_vst3(owner, parent),
                EditorOwner::Clap(plugin) => Editor::open_clap(plugin, parent),
            }
        }
        .expect("the editor opens");
        let (w, h) = editor.size();
        assert!(w > 0.0 && h > 0.0, "preferred size {w} × {h}");
        println!("  {bundle}: {w} × {h}");
        assert_eq!(editor.screen_rect(), None, "not placed yet");
        editor.place(Rect::new(10.0, 10.0, w, h), None, 1000.0, true);
        let shown = editor.screen_rect().expect("placed in a window");
        assert_eq!((shown.w, shown.h), (w, h));
        // Half of it scrolled out of a dock on the left: the visible
        // half shows.
        let dock = Rect::new(10.0 + w / 2.0, 0.0, 1600.0, 1000.0);
        editor.place(Rect::new(10.0, 10.0, w, h), Some(dock), 1000.0, true);
        let cut = editor.screen_rect().expect("still partly visible");
        assert_eq!((cut.w, cut.h), (w / 2.0, h));
        editor.place(Rect::new(10.0, 10.0, w, h), None, 1000.0, false);
        assert_eq!(editor.screen_rect(), None, "hidden");
        drop(editor);
        drop((processor, controller));
    }

    pub const TESTS: &[(&str, fn())] = &[
        ("vst3_anvil_embeds", || embeds("VST3/BitdepthAnvil.vst3")),
        ("clap_anvil_embeds", || embeds("CLAP/BitdepthAnvil.clap")),
    ];
}

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let ignored = flag("--ignored") || flag("--include-ignored");
    if flag("--list") {
        if ignored {
            for (name, _) in real::TESTS {
                println!("{name}: test");
            }
        }
        return;
    }
    if !ignored {
        println!(
            "{} ignored (needs installed plugins and AppKit): run with -- --ignored",
            real::TESTS.len()
        );
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let exact = flag("--exact");
    let chosen = real::TESTS.iter().filter(|(name, _)| {
        filters.is_empty()
            || filters.iter().any(|f| {
                if exact {
                    name == f
                } else {
                    name.contains(f.as_str())
                }
            })
    });
    let (mut ran, mut failed) = (0, 0);
    for (name, test) in chosen {
        ran += 1;
        match std::panic::catch_unwind(test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    println!(
        "\ntest result: {}. {} passed; {failed} failed",
        if failed == 0 { "ok" } else { "FAILED" },
        ran - failed
    );
    if failed > 0 {
        std::process::exit(101);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
