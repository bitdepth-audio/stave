//! `bitdepth` — the Bitdepth DAW library (shared between desktop and WebAssembly).

#[cfg(not(target_arch = "wasm32"))]
pub type Instant = std::time::Instant;
#[cfg(target_arch = "wasm32")]
pub type Instant = web_time::Instant;

pub mod about;
#[cfg(test)]
mod alloc_guard;
#[cfg(not(target_arch = "wasm32"))]
pub mod api;
#[cfg(not(target_arch = "wasm32"))]
pub mod api_gateway;
pub mod api_harmony;
#[cfg(test)]
mod api_harmony_test;
#[cfg(not(target_arch = "wasm32"))]
pub mod api_notes;
pub mod app;
pub mod ara;
pub mod arrange;
pub mod audio_clip;
pub mod automation;
#[cfg(test)]
mod automation_place_test;
pub mod browser;
#[cfg(not(target_arch = "wasm32"))]
pub mod bundled_plugins;
pub mod capture_window;
pub mod channel_strip;
#[cfg(test)]
mod channel_strip_test;
pub mod chat;
pub mod console;
#[cfg(not(target_arch = "wasm32"))]
pub mod cores;
pub mod crash;
pub mod dawproject;
pub mod develop;
pub mod device;
pub mod dock;
pub mod dock_scroll;
#[cfg(test)]
mod drawn_test;
pub mod export;
pub mod finder;
pub mod fonts;
pub mod graph;
#[cfg(test)]
mod graph_sends_test;
pub mod harmony;
pub mod keys;
pub mod keyscope;
pub mod media;
pub mod menubar;
pub mod midi_prefs;
pub mod mixer;
pub mod modal;
pub mod models;
pub mod note_expr;
pub mod offline;
pub mod piano;
pub mod piano_expr;
pub mod plugin_blurbs;
pub mod plugins;
pub mod prefs;
pub mod processors;
pub mod projects;
pub mod quit;
pub mod recording;
pub mod rig;
pub mod run_loop;
pub mod safe_mode;
pub mod script;
pub mod session;
pub mod settings;
pub mod settings_file;
pub mod settings_midi;
pub mod studio;
pub mod theme;
pub mod topbar;
pub mod ui_state;
pub mod update;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod widgets;
