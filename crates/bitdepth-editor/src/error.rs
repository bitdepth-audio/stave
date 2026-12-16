//! Why an editor would not open.

use std::fmt;

/// Why [`Editor`](crate::Editor) could not open a plugin's editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorError {
    /// The plugin handle or the parent view was null.
    Null,
    /// Embedding is not built for this platform (Linux).
    Unsupported,
    /// VST3: the owner is no `IEditController`.
    NoEditController,
    /// VST3: `createView("editor")` returned nothing; CLAP: no `clap.gui`.
    NoEditor,
    /// CLAP: the plugin's GUI can't embed through the platform's window
    /// API (`cocoa`, `win32`).
    NoEmbedding,
    /// The plugin reported an empty preferred size.
    EmptySize,
    /// The plugin or the system refused a call (the call's name; VST3's
    /// result code or the system's error).
    Refused { call: &'static str, result: i32 },
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("no plugin handle or no parent view"),
            Self::Unsupported => {
                f.write_str("embedding a plugin editor is not supported on this platform")
            }
            Self::NoEditController => f.write_str("the plugin has no IEditController"),
            Self::NoEditor => f.write_str("the plugin has no editor"),
            Self::NoEmbedding => f.write_str("the plugin's GUI cannot embed in a window"),
            Self::EmptySize => f.write_str("the plugin's editor reports an empty size"),
            Self::Refused { call, result } => write!(f, "{call} was refused ({result})"),
        }
    }
}

impl std::error::Error for EditorError {}
