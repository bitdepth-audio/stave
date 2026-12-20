//! The window's own state, published for the local API (`GET /api/ui`)
//! so tests and agents can read what the UI shows without screenshots:
//! each view publishes a JSON value under its name once per frame it
//! changes. The API thread only reads.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

fn store() -> &'static Mutex<BTreeMap<&'static str, serde_json::Value>> {
    static S: OnceLock<Mutex<BTreeMap<&'static str, serde_json::Value>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Publish `value` as view `key`'s state.
pub fn publish(key: &'static str, value: serde_json::Value) {
    let mut s = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if s.get(key) != Some(&value) {
        s.insert(key, value);
    }
}

/// Every view's last published state.
pub fn snapshot() -> serde_json::Value {
    let s = store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    serde_json::Value::Object(
        s.iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect(),
    )
}

/// A change to what the window shows, asked for through the API
/// (`POST /api/ui?do=…`), so a test can put the UI in any state. The
/// window applies queued commands at the start of its next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCommand {
    /// The bottom panel shows this view.
    Detail(crate::mixer::Detail),
    /// Show plugin `uid` alone in the device dock (and the dock).
    Expand(u32),
    /// Back to the dock's row.
    Shrink,
}

impl std::str::FromStr for UiCommand {
    type Err = String;
    /// `mixer`, `effects`, `devices`, `clip`, `expand:UID`, `shrink`.
    fn from_str(s: &str) -> Result<Self, String> {
        use crate::mixer::Detail;
        Ok(match s {
            "mixer" => UiCommand::Detail(Detail::Mixer),
            "effects" => UiCommand::Detail(Detail::Effects),
            "devices" => UiCommand::Detail(Detail::Devices),
            "clip" => UiCommand::Detail(Detail::Clip),
            "shrink" => UiCommand::Shrink,
            _ => match s.strip_prefix("expand:").map(str::parse::<u32>) {
                Some(Ok(uid)) => UiCommand::Expand(uid),
                _ => {
                    return Err(format!(
                    "unknown UI command {s:?}: mixer, effects, devices, clip, expand:UID or shrink"
                ))
                }
            },
        })
    }
}

fn queue() -> &'static Mutex<Vec<UiCommand>> {
    static Q: OnceLock<Mutex<Vec<UiCommand>>> = OnceLock::new();
    Q.get_or_init(Default::default)
}

fn waker() -> &'static OnceLock<eframe::egui::Context> {
    static W: OnceLock<eframe::egui::Context> = OnceLock::new();
    &W
}

/// The window's context, so a queued command wakes an idle window.
pub fn set_waker(ctx: &eframe::egui::Context) {
    let _ = waker().set(ctx.clone());
}

/// Queue `c` for the window's next frame (and wake it).
pub fn command(c: UiCommand) {
    queue()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(c);
    if let Some(ctx) = waker().get() {
        // A layout change settles over two frames (the panel, then what
        // is in it): ask for one now and one just after.
        ctx.request_repaint();
        ctx.request_repaint_after(std::time::Duration::from_millis(60));
    }
}

/// The commands queued since the last call (the window's turn).
pub fn take_commands() -> Vec<UiCommand> {
    std::mem::take(
        &mut *queue()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_and_refuse_with_the_list() {
        assert_eq!("expand:7".parse(), Ok(UiCommand::Expand(7)));
        assert_eq!(
            "devices".parse(),
            Ok(UiCommand::Detail(crate::mixer::Detail::Devices))
        );
        let e = "expand:x".parse::<UiCommand>().unwrap_err();
        assert!(e.contains("expand:UID"), "{e}");
    }
}
