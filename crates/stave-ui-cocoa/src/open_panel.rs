//! The open-file dialog a face's `Gesture::Open` asks for: AppKit's
//! `NSOpenPanel`, run modally over the host on the main thread, one file,
//! filtered to the request's extensions.

use core::ffi::{c_char, c_void, CStr};
use std::ffi::CString;
use std::path::PathBuf;

use stave_face::OpenFile;

use crate::objc::{class, sel, send, MainThread, Obj};

/// `NSModalResponseOK`.
const OK: i64 = 1;

/// An autoreleased `NSString` of `text` (`None` for text with a NUL).
fn ns_string(_main: MainThread, text: &str) -> Option<Obj> {
    let c = CString::new(text).ok()?;
    // SAFETY: `stringWithUTF8String:` takes a NUL-terminated UTF-8 string
    // (copied before it returns) and returns an autoreleased NSString or nil.
    unsafe {
        send::<_, Option<Obj>>(
            class(c"NSString"),
            sel!(c"stringWithUTF8String:"),
            (c.as_ptr(),),
        )
    }
}

/// Show the dialog for `request` and wait: the file chosen, or `None`
/// when the person cancels.
pub(crate) fn choose(main: MainThread, request: &OpenFile) -> Option<PathBuf> {
    // SAFETY: every message below is an NSOpenPanel / NSSavePanel /
    // NSMutableArray / NSURL / NSString method with its real signature,
    // sent on the main thread (`main`); the objects are autoreleased into
    // the event's pool and outlive the call.
    unsafe {
        let panel: Obj = send::<_, Option<Obj>>(class(c"NSOpenPanel"), sel!(c"openPanel"), ())?;
        send::<_, ()>(panel, sel!(c"setCanChooseFiles:"), (true,));
        send::<_, ()>(panel, sel!(c"setCanChooseDirectories:"), (false,));
        send::<_, ()>(panel, sel!(c"setAllowsMultipleSelection:"), (false,));
        send::<_, ()>(panel, sel!(c"setResolvesAliases:"), (true,));
        if let Some(title) = ns_string(main, request.title) {
            send::<_, ()>(panel, sel!(c"setTitle:"), (title,));
            send::<_, ()>(panel, sel!(c"setMessage:"), (title,));
        }
        if !request.extensions.is_empty() {
            let types: Obj = send::<_, Option<Obj>>(class(c"NSMutableArray"), sel!(c"array"), ())?;
            for ext in request.extensions {
                if let Some(s) = ns_string(main, ext) {
                    send::<_, ()>(types, sel!(c"addObject:"), (s,));
                }
            }
            // Deprecated for `allowedContentTypes` (macOS 12), which needs
            // UTType objects; the extension list still filters everywhere.
            send::<_, ()>(panel, sel!(c"setAllowedFileTypes:"), (types,));
        }
        if send::<_, i64>(panel, sel!(c"runModal"), ()) != OK {
            return None;
        }
        let urls = send::<_, Option<Obj>>(panel, sel!(c"URLs"), ())?;
        let url = send::<_, Option<Obj>>(urls, sel!(c"firstObject"), ())?;
        let path = send::<_, Option<Obj>>(url, sel!(c"path"), ())?;
        let utf8: *mut c_void = send(path, sel!(c"UTF8String"), ());
        if utf8.is_null() {
            return None;
        }
        // SAFETY: `UTF8String` returns a NUL-terminated string owned by the
        // (autoreleased, live) NSString.
        let text = CStr::from_ptr(utf8.cast::<c_char>().cast_const());
        Some(PathBuf::from(text.to_string_lossy().into_owned()))
    }
}
