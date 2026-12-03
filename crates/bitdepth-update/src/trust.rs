//! Whether a downloaded app may replace the installed one.
//!
//! A shipped Bitdepth requires [`gatekeeper`]: the signature is intact
//! (`codesign --verify`) and Gatekeeper accepts the app (`spctl`, which
//! needs a Developer ID signature and notarization). Until releases are
//! signed (docs/shipping.md) every update is refused, which is the point:
//! an unsigned download never replaces the app.

use std::path::Path;

use crate::tool;

/// A check run on the new app before it is swapped in.
pub type Trust = fn(&Path) -> Result<(), String>;

/// The signature covers every file and nothing was changed after signing.
pub fn codesign(app: &Path) -> Result<(), String> {
    tool::run(
        "/usr/bin/codesign",
        &[&"--verify", &"--deep", &"--strict", &app],
    )
    .map(drop)
    .map_err(|e| format!("the update's signature is broken: {e}"))
}

/// `codesign`, then Gatekeeper's assessment for launching it.
pub fn gatekeeper(app: &Path) -> Result<(), String> {
    codesign(app)?;
    tool::run(
        "/usr/sbin/spctl",
        &[&"--assess", &"--type", &"execute", &app],
    )
    .map(drop)
    .map_err(|e| format!("Gatekeeper refuses the update: {e}"))
}
