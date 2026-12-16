//! The open-file dialog a face's `Gesture::Open` asks for: the common
//! dialog's `GetOpenFileNameW`, modal over the face's window, one file,
//! filtered to the request's extensions.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use stave_face::OpenFile;

use crate::sys::{
    GetOpenFileNameW, HWND, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};

/// The longest path the dialog returns, in UTF-16 units (the long-path
/// limit, so no chosen file is cut).
const MAX_PATH_UNITS: usize = 32_768;

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text).encode_wide().collect()
}

/// The dialog's filter: pairs of NUL-terminated strings, a NUL after the
/// last ("Audio (*.wav;*.aiff)\0*.wav;*.aiff\0\0"); every file when the
/// request names no extension.
pub(crate) fn filter(request: &OpenFile) -> Vec<u16> {
    let pattern = if request.extensions.is_empty() {
        String::from("*.*")
    } else {
        request
            .extensions
            .iter()
            .map(|e| format!("*.{e}"))
            .collect::<Vec<_>>()
            .join(";")
    };
    let mut out = wide(&format!("{} ({pattern})", request.title));
    out.push(0);
    out.extend(wide(&pattern));
    out.extend([0, 0]);
    out
}

/// Show the dialog for `request` over `owner` and wait: the file chosen,
/// or `None` when the person cancels.
///
/// # Safety
/// `owner` is a live window of this thread (or null).
pub(crate) unsafe fn choose(owner: HWND, request: &OpenFile) -> Option<PathBuf> {
    let filter = filter(request);
    let mut title = wide(request.title);
    title.push(0);
    let mut file = vec![0u16; MAX_PATH_UNITS];
    let mut ofn = OPENFILENAMEW {
        lStructSize: core::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        hInstance: core::ptr::null_mut(),
        lpstrFilter: filter.as_ptr(),
        lpstrCustomFilter: core::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        lpstrFileTitle: core::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: core::ptr::null(),
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: core::ptr::null(),
        lCustData: 0,
        lpfnHook: core::ptr::null_mut(),
        lpTemplateName: core::ptr::null(),
        pvReserved: core::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };
    // SAFETY: `ofn` is fully initialised with its own size; every buffer
    // it points at lives (and keeps its length) until the call returns;
    // `owner` per this function's contract.
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = file.iter().position(|&u| u == 0).unwrap_or(file.len());
    Some(PathBuf::from(OsString::from_wide(&file[..len])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_offers_the_extensions_then_ends_twice() {
        let request = OpenFile::new("IR", &["wav", "aiff"], |_| {});
        let text = String::from_utf16(&filter(&request)).unwrap();
        assert_eq!(text, "IR (*.wav;*.aiff)\0*.wav;*.aiff\0\0");
        let any = OpenFile::new("Any", &[], |_| {});
        assert_eq!(
            String::from_utf16(&filter(&any)).unwrap(),
            "Any (*.*)\0*.*\0\0"
        );
    }
}
