//! Why an editor would not open.

use std::fmt;

/// Why [`Editor`](crate::Editor) could not open a plugin's editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorError {
    /// The plugin handle or the parent view was null.
    Null,
    /// Embedding is macOS-only for now (an NSView over the app's surface).
    Unsupported,
    /// VST3: the owner is no `IEditController`.
    NoEditController,
    /// VST3: `createView("editor")` returned nothing; CLAP: no `clap.gui`.
    NoEditor,
    /// CLAP: the plugin's GUI can't embed as a `cocoa` view.
    NoCocoa,
    /// The plugin reported an empty preferred size.
    EmptySize,
    /// The plugin refused a GUI call (the call's name; VST3's result code).
    Refused { call: &'static str, result: i32 },
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("no plugin handle or no parent view"),
            Self::Unsupported => f.write_str("embedding a plugin editor is macOS-only"),
            Self::NoEditController => f.write_str("the plugin has no IEditController"),
            Self::NoEditor => f.write_str("the plugin has no editor"),
            Self::NoCocoa => f.write_str("the plugin's GUI cannot embed as a cocoa view"),
            Self::EmptySize => f.write_str("the plugin's editor reports an empty size"),
            Self::Refused { call, result } => write!(f, "the plugin refused {call} ({result})"),
        }
    }
}

impl std::error::Error for EditorError {}
