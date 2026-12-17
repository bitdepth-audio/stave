//! Spoken replies: the chat says its reply aloud, sentence by sentence as
//! it streams in (only to messages asked by voice, by default; the header's
//! Speak menu chooses). Markdown, code and tables are left out
//! (sentences.rs, clean.rs). Speech runs on its own thread through a voice
//! in another process (speaker.rs, engine.rs), never through Bloom's audio
//! engine. Bitdepth Voice reads whether Bloom is speaking (activity.rs,
//! GET /api/chat/speech) to stop listening meanwhile, and hushes it when its
//! push-to-talk key goes down (POST /api/chat/hush).

pub mod activity;
pub mod clean;
pub mod engine;
pub mod menu;
pub mod prefs;
pub mod reply;
pub mod sentences;
pub mod speaker;

pub use activity::Activity;
pub use prefs::{Mode, Prefs};
pub use reply::Reply;
pub use speaker::Speaker;
