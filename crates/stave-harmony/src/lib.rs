//! Portable pitch and harmony values shared by Bloom and stave plugins:
//! chord symbols and keys (read and written as text), the harmony in
//! force at a moment ([`HarmonyContext`], what a plugin reads in its audio
//! callback) and finding chords and keys in notes ([`detect`]).
//!
//! Nothing here allocates except [`detect`], which runs off the audio
//! thread.

mod chord;
mod context;
pub mod detect;
mod key;
mod pitch;

pub use chord::{
    parse, parse_or_none, Extension, Modifier, Modifiers, ParseError, Quality, Seventh, Symbol,
    Triad, NO_CHORD,
};
pub use context::HarmonyContext;
pub use key::{parse_key, Key, Mode};
pub use pitch::{PitchClass, PitchSet, SpelledPitch};
