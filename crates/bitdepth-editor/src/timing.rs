//! [`EditorTiming`]: what one open editor costs the app's main thread —
//! its view's paints (timed on macOS around each `drawRect:` under the
//! editor's container) and the host's own calls into it (`place`,
//! `fit`) — and whether it is attached to the window.
//!
//! Lock-free counters: the main thread adds, any thread (the HTTP API)
//! reads.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// One editor's main-thread cost so far (see the module).
#[derive(Debug, Default)]
pub struct EditorTiming {
    paint_ns: AtomicU64,
    paints: AtomicU64,
    max_paint_ns: AtomicU64,
    host_ns: AtomicU64,
    attached: AtomicBool,
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

impl EditorTiming {
    /// One paint of the editor's view, `took` long.
    pub fn add_paint(&self, took: Duration) {
        let ns = nanos(took);
        self.paint_ns.fetch_add(ns, Ordering::Relaxed);
        self.paints.fetch_add(1, Ordering::Relaxed);
        self.max_paint_ns.fetch_max(ns, Ordering::Relaxed);
    }

    /// One host call into the editor, `took` long.
    pub fn add_host(&self, took: Duration) {
        self.host_ns.fetch_add(nanos(took), Ordering::Relaxed);
    }

    /// `(paint ns, paints, host ns)` since the editor opened.
    pub fn totals(&self) -> (u64, u64, u64) {
        (
            self.paint_ns.load(Ordering::Relaxed),
            self.paints.load(Ordering::Relaxed),
            self.host_ns.load(Ordering::Relaxed),
        )
    }

    /// The longest single paint since the last [`reset_max`](Self::reset_max).
    pub fn max_paint_ns(&self) -> u64 {
        self.max_paint_ns.load(Ordering::Relaxed)
    }

    pub fn reset_max(&self) {
        self.max_paint_ns.store(0, Ordering::Relaxed);
    }

    /// Whether the editor's views are in the window now (a hidden editor
    /// is taken out of it, so it neither draws nor runs window-driven
    /// timers).
    pub fn attached(&self) -> bool {
        self.attached.load(Ordering::Relaxed)
    }

    pub(crate) fn set_attached(&self, on: bool) {
        self.attached.store(on, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paints_and_host_calls_add_up() {
        let t = EditorTiming::default();
        t.add_paint(Duration::from_millis(3));
        t.add_paint(Duration::from_millis(5));
        t.add_host(Duration::from_micros(40));
        assert_eq!(t.totals(), (8_000_000, 2, 40_000));
        assert_eq!(t.max_paint_ns(), 5_000_000);
        t.reset_max();
        assert_eq!(t.max_paint_ns(), 0);
    }
}
