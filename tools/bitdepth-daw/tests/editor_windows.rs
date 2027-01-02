//! A plugin's editor in Bloom on Windows, below the window: Bloom's API
//! opens no editor (the dock does, in the app's window), so this drives
//! what the dock drives. Tilt (built beside this test) is opened as a
//! Bloom insert from its VST3 and from its CLAP, its editor opened the
//! way the dock opens one under a window this test makes, and the thread
//! then runs only Bloom's windowless loop (`run_loop::service`, as
//! `bitdepth open --headless` does). The loop must serve the plugin's
//! window: its queued messages (the face's repaint timer; a repaint,
//! where a desktop shows windows) must reach the face's own window
//! procedure, which only a loop that dispatches them does; and a
//! parameter set through the insert's control shows on the face.
//!
//! Nothing here needs a visible desktop: the face's messages are read
//! at its window procedure and its drawing through `WM_PRINTCLIENT`.

#![cfg(windows)]

#[path = "../../../crates/bitdepth-editor/tests/support/mod.rs"]
mod support;

use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bitdepth_daw::run_loop;
use bitdepth_editor::{Editor, Rect};
use bitdepth_engine::{InlinePool, ProcessContext, Processor, Transport};
use bitdepth_plugins::{EditorOwner, Format, Insert, Kind, PluginId, PluginInfo};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_PAINT, WM_TIMER};

use support::tilt;
use support::win32::{drawn, Parent, Watch};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 256;

static TICKS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn tick(_window: HWND, _message: u32, _id: usize, _time: u32) {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

#[test]
fn the_windowless_loop_serves_the_threads_messages_for_its_period() {
    // A timer with a callback fires only when its message is dispatched.
    // SAFETY: a thread timer (no window) with our callback, killed below.
    let timer = unsafe { SetTimer(ptr::null_mut(), 0, 10, Some(tick)) };
    assert_ne!(timer, 0, "no timer");
    let began = Instant::now();
    run_loop::service(Duration::from_millis(400));
    let took = began.elapsed();
    // SAFETY: the timer made above.
    unsafe { KillTimer(ptr::null_mut(), timer) };
    let ticks = TICKS.load(Ordering::Relaxed);
    assert!(
        ticks >= 10,
        "a 10 ms timer fired {ticks} times in 400 ms of Bloom's windowless loop"
    );
    assert!(
        (Duration::from_millis(400)..Duration::from_secs(2)).contains(&took),
        "the loop ran {took:?} for a 400 ms period"
    );
}

/// Run Bloom's windowless loop until `message` has reached the watched
/// window's procedure, for at most `limit`. Whether it did.
fn served(watch: &Watch, message: u32, limit: Duration) -> bool {
    let began = Instant::now();
    loop {
        run_loop::service(Duration::from_millis(10));
        if watch.take().contains(&message) {
            return true;
        }
        if began.elapsed() >= limit {
            return false;
        }
    }
}

fn an_inserts_editor_lives_on_the_windowless_loop(format: Format) {
    let installed = tilt::install_in_scratch(&format!("bloom-editor-{format:?}"));
    let info = PluginInfo {
        id: PluginId::Bundle(match format {
            Format::Vst3 => installed.vst3,
            Format::Clap => installed.clap,
            Format::AudioUnit => unreachable!("Audio Units are a macOS format"),
        }),
        name: "Stave Tilt".into(),
        vendor: String::new(),
        format,
        kind: Kind::Effect,
    };
    let (mut processor, mut control) =
        Insert::open(&info, RATE, BLOCK).unwrap_or_else(|e| panic!("Tilt does not open: {e}"));
    processor.prepare(RATE, BLOCK);
    let parent = Parent::new();
    // SAFETY: this thread made the parent and opened the insert; the
    // editor is dropped before both, below.
    let editor = unsafe {
        match control.editor_owner().expect("a format with editors") {
            EditorOwner::Vst3(owner) => Editor::open_vst3(owner, parent.0),
            EditorOwner::Clap(plugin) => Editor::open_clap(plugin, parent.0),
        }
    }
    .unwrap_or_else(|e| panic!("the editor does not open: {e}"));
    let (w, h) = editor.size();
    assert!(w > 0.0 && h > 0.0, "preferred size {w} × {h}");
    editor.place(Rect::new(0.0, 0.0, w, h), None, parent.height(), true);
    let (_, _, face) = parent.tree();
    let watch = Watch::new(face);

    // The face's repaint timer is a queued message. With nothing serving
    // the thread's queue it never reaches the face...
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !watch.take().contains(&WM_TIMER),
        "a timer reached the face with no loop running: the check below would prove nothing"
    );
    // ...and Bloom's windowless loop delivers it.
    assert!(
        served(&watch, WM_TIMER, Duration::from_secs(5)),
        "5 s of Bloom's windowless loop delivered no WM_TIMER to the plugin's face"
    );
    // Let it settle: no repaint pending.
    let settling = Instant::now();
    while served(&watch, WM_PAINT, Duration::from_millis(300)) {
        assert!(
            settling.elapsed() < Duration::from_secs(10),
            "the face never stops repainting"
        );
    }
    let before = drawn(face);
    assert!(
        before.chunks_exact(4).any(|p| p[..3] != before[..3]),
        "the plugin draws a blank face"
    );

    // Tilt's first parameter, set as the API sets one: through the
    // insert's control, taken by the processor at its next block.
    assert!(control.set_value(0, 1.0), "a settable parameter");
    let quiet = [0.0f32; BLOCK];
    let (mut left, mut right) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let mut outputs: [&mut [f32]; 2] = [&mut left, &mut right];
    processor.process(&mut ProcessContext {
        inputs: &[&quiet, &quiet],
        outputs: &mut outputs,
        frames: BLOCK,
        events: &[],
        transport: Transport::default(),
        harmony: None,
        pool: &InlinePool,
    });
    control.poll();
    watch.take();
    // Where a desktop shows windows the face asks for its own repaint
    // at its next timer, and the loop delivers that too; a session
    // without one never paints, and there the timer is the evidence.
    let (message, name) = if parent.on_a_desktop() {
        (WM_PAINT, "WM_PAINT")
    } else {
        println!(
            "no desktop in this session: windows are never painted, the repaint is not checked"
        );
        (WM_TIMER, "WM_TIMER")
    };
    assert!(
        served(&watch, message, Duration::from_secs(5)),
        "Bloom's windowless loop delivered no {name} to the face after its parameter changed"
    );
    assert_ne!(
        before,
        drawn(face),
        "the face does not show the parameter Bloom set"
    );

    drop(watch);
    drop(editor);
    assert!(
        parent.descendants().is_empty(),
        "closing the editor left a window under Bloom's"
    );
    drop((processor, control));
}

#[test]
fn a_vst3_inserts_editor_lives_on_the_windowless_loop() {
    an_inserts_editor_lives_on_the_windowless_loop(Format::Vst3);
}

#[test]
fn a_clap_inserts_editor_lives_on_the_windowless_loop() {
    an_inserts_editor_lives_on_the_windowless_loop(Format::Clap);
}
