//! Sideways scrolling over plugin editors in the device dock.
//!
//! A plugin's editor is a native view over Bloom's window, so the window
//! never hears a scroll over it: before this, the dock's row scrolled only
//! by the thin strip under the faces. On macOS a local event monitor sees
//! every scroll before any view does; one over a face shown in the dock
//! that is mostly sideways (a trackpad swipe, Shift and the wheel) is taken
//! for the dock's row, and an up-down one still goes to the plugin (its
//! knobs turn by the wheel). Elsewhere there is nothing to take.

use std::sync::Mutex;

/// The window's height in points, and the faces shown in the dock this
/// frame (egui points: x, y from the top left, width, height).
static FACES: Mutex<(f64, Vec<[f32; 4]>)> = Mutex::new((0.0, Vec::new()));

/// Sideways travel taken over the faces and not yet applied, points
/// (positive: the content moves right, as AppKit's scrolling deltas).
static PENDING: Mutex<f32> = Mutex::new(0.0);

/// Points a line of a wheel without precise deltas moves the row.
#[cfg(target_os = "macos")]
const LINE: f64 = 40.0;

/// The faces the dock shows now (from the dock, every frame).
pub fn set_faces(window_h: f64, faces: Vec<[f32; 4]>) {
    if let Ok(mut f) = FACES.lock() {
        *f = (window_h, faces);
    }
}

/// The sideways travel taken since the last call.
pub fn take() -> f32 {
    PENDING.lock().map_or(0.0, |mut p| std::mem::take(&mut *p))
}

/// Whether a scroll at window point (`x`, `y` from the bottom left) moving
/// (`dx`, `dy`) is the dock's: over a shown face, and mostly sideways.
pub fn claims(x: f64, y_up: f64, dx: f64, dy: f64) -> bool {
    if dx.abs() <= dy.abs() || dx == 0.0 {
        return false;
    }
    let Ok(f) = FACES.lock() else { return false };
    let (h, faces) = &*f;
    let y = *h - y_up;
    faces.iter().any(|r| {
        let (rx, ry, rw, rh) = (
            f64::from(r[0]),
            f64::from(r[1]),
            f64::from(r[2]),
            f64::from(r[3]),
        );
        x >= rx && x < rx + rw && y >= ry && y < ry + rh
    })
}

#[cfg(any(target_os = "macos", test))]
fn add(dx: f32) {
    if let Ok(mut p) = PENDING.lock() {
        *p += dx;
    }
}

/// Start watching scrolls (once; main thread).
#[cfg(target_os = "macos")]
pub fn install() {
    use std::ptr::NonNull;
    use std::sync::Once;

    use block2::RcBlock;
    use objc2_app_kit::{NSEvent, NSEventMask};

    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let handler = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit hands the monitor a live event for the call.
            let e = unsafe { event.as_ref() };
            // Only scrolls in Bloom's own window: the faces' rects mean
            // nothing in any other (a floating editor, Develop).
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return event.as_ptr();
            };
            let main = objc2_app_kit::NSApplication::sharedApplication(mtm).mainWindow();
            let ours = match (e.window(mtm), main) {
                (Some(w), Some(m)) => std::ptr::eq(&*w, &*m),
                _ => false,
            };
            if !ours {
                return event.as_ptr();
            }
            let at = e.locationInWindow();
            let (mut dx, mut dy) = (e.scrollingDeltaX(), e.scrollingDeltaY());
            if !e.hasPreciseScrollingDeltas() {
                dx *= LINE;
                dy *= LINE;
            }
            if claims(at.x, at.y, dx, dy) {
                add(dx as f32);
                return std::ptr::null_mut();
            }
            event.as_ptr()
        });
        // SAFETY: a local monitor on the main thread; the handler only
        // reads the event and two mutexes. The monitor lives as long as
        // the app (it is never removed).
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::ScrollWheel,
                &handler,
            )
        };
        std::mem::forget(monitor);
    });
}

#[cfg(not(target_os = "macos"))]
pub fn install() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sideways_scroll_over_a_face_is_the_docks_and_an_upright_one_the_plugins() {
        // A 1000-pt window; one face at (100, 600) 300 × 200 (egui, top left).
        set_faces(1000.0, vec![[100.0, 600.0, 300.0, 200.0]]);
        // (200, 700) from the top is (200, 300) from the bottom.
        assert!(claims(200.0, 300.0, -12.0, 2.0), "a swipe over the face");
        assert!(
            !claims(200.0, 300.0, 1.0, -8.0),
            "a wheel over the face turns its knobs"
        );
        assert!(!claims(50.0, 300.0, -12.0, 0.0), "beside the face");
        assert!(!claims(200.0, 900.0, -12.0, 0.0), "above the dock");
        add(-12.0);
        add(-3.0);
        assert_eq!(take(), -15.0);
        assert_eq!(take(), 0.0);
        set_faces(1000.0, Vec::new());
        assert!(!claims(200.0, 300.0, -12.0, 0.0), "no faces shown");
    }
}
