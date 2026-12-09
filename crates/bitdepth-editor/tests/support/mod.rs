//! Test support shared by the tests that host a real plugin: this
//! crate's `embed_windows.rs`, and Bloom's `editor_windows.rs` and
//! `headless.rs` (which name this file by path). Each uses a part.
//!
//! ```text
//! tilt.rs   the Tilt example's library, installed as hosts find it
//! win32.rs  a parent window, and reading a window tree, its messages
//!           and its drawing back without a desktop (Windows)
//! ```
#![allow(dead_code)]

pub mod tilt;
#[cfg(windows)]
pub mod win32;
