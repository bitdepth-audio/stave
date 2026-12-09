//! Hooks the device layer runs on engine threads.

use std::fmt;
use std::sync::Arc;

/// Callbacks run on engine-owned threads.
///
/// `on_worker_start(i)` runs on worker `i` (1-based; the device callback
/// thread is worker 0 and is the device layer's own) before it takes any
/// work, and again before its next block after
/// [`AudioEngine::rehook`](crate::AudioEngine::rehook) installs new hooks.
/// The device layer uses it to make the worker realtime: on macOS the
/// Mach time-constraint policy and the device's workgroup (leaving the
/// previous one first), on Windows and Linux the host's realtime priority.
#[derive(Clone)]
pub struct ThreadHooks {
    pub on_worker_start: Arc<dyn Fn(usize) + Send + Sync>,
}

impl Default for ThreadHooks {
    fn default() -> Self {
        Self {
            on_worker_start: Arc::new(|_| {}),
        }
    }
}

impl fmt::Debug for ThreadHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ThreadHooks")
    }
}
