//! In-app updates for the Bitdepth DAW (macOS).
//!
//! The app reads a JSON appcast ([`appcast`]) at most daily ([`state`]),
//! offers a newer release, downloads its DMG, checks it against the
//! appcast's size and SHA-256, takes the app out, checks it is the right
//! app at the promised version and that `codesign` and Gatekeeper accept
//! it ([`trust`]), and swaps it in atomically when the app quits, then
//! relaunches ([`swap`]). [`Updater`] runs it all off the window's thread.
//!
//! Appcast signatures are not checked yet: [`signature`] is the extension
//! point (docs/shipping.md says how to fill it).

pub mod appcast;
pub mod bundle;
pub mod digest;
pub mod dmg;
pub mod fetch;
pub mod macos;
pub mod signature;
pub mod stage;
pub mod state;
pub mod swap;
mod tool;
pub mod trust;
pub mod updater;
pub mod version;

pub use appcast::{Appcast, Release};
pub use updater::{Config, Status, Updater};
pub use version::Version;
