//! The Windows executable as Explorer meets it (`build.rs`,
//! `windows/resource.rs`, `src/console.rs`): Windows itself reads back the
//! version information and finds the icon, the file is a GUI-subsystem
//! program (double-clicking it opens no console window), and it still
//! prints its usage to a caller that gave it a pipe.
//!
//! `BLOOM_BIN` checks another binary (a packaged build) instead.

#![cfg(windows)]

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::LibraryLoader::{
    FindResourceW, LoadLibraryExW, LOAD_LIBRARY_AS_DATAFILE,
};

fn bloom_bin() -> PathBuf {
    std::env::var_os("BLOOM_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_bitdepth")),
        PathBuf::from,
    )
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// One string of the file's version information, as Windows reads it.
fn version_string(file: &Path, name: &str) -> Option<String> {
    let path = wide(file.as_os_str());
    // SAFETY: `path` is NUL-terminated; the buffer is as long as the
    // size Windows asked for; VerQueryValueW points into that buffer,
    // which outlives the read of `len` UTF-16 units.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut info = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, info.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let key = wide(format!(r"\StringFileInfo\040904B0\{name}").as_ref());
        let (mut text, mut len) = (std::ptr::null_mut(), 0u32);
        if VerQueryValueW(info.as_ptr().cast(), key.as_ptr(), &mut text, &mut len) == 0 {
            return None;
        }
        let units = std::slice::from_raw_parts(text.cast::<u16>(), len as usize);
        Some(
            String::from_utf16_lossy(units)
                .trim_end_matches('\0')
                .to_string(),
        )
    }
}

#[test]
fn windows_reads_the_version_information() {
    let exe = bloom_bin();
    let read = |name: &str| version_string(&exe, name);
    assert_eq!(read("ProductName").as_deref(), Some("Bloom"));
    assert_eq!(read("FileDescription").as_deref(), Some("Bloom"));
    assert_eq!(read("CompanyName").as_deref(), Some("Bitdepth Audio"));
    assert_eq!(
        read("FileVersion").as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(
        read("ProductVersion").as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn the_executable_carries_an_icon() {
    let path = wide(bloom_bin().as_os_str());
    // SAFETY: the file is mapped as data only (no code runs); integer
    // resource names and types are passed as their MAKEINTRESOURCE form.
    let found = unsafe {
        let module = LoadLibraryExW(
            path.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE,
        );
        assert!(!module.is_null(), "{}", std::io::Error::last_os_error());
        // RT_GROUP_ICON (14) named 1, and its first image, RT_ICON (3) named 1.
        let id = std::ptr::without_provenance::<u16>;
        let group = FindResourceW(module, id(1), id(14));
        let image = FindResourceW(module, id(1), id(3));
        FreeLibrary(module);
        !group.is_null() && !image.is_null()
    };
    assert!(found, "no icon group 1 in {}", bloom_bin().display());
}

#[test]
fn it_is_a_gui_program_that_still_prints_to_a_pipe() {
    let exe = bloom_bin();
    let bytes = std::fs::read(&exe).unwrap();
    let pe = u32::from_le_bytes(bytes[0x3C..0x40].try_into().unwrap()) as usize;
    assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
    // The optional header follows the 4-byte signature and the 20-byte
    // file header; Subsystem is at its offset 68. 2: Windows GUI.
    let subsystem = u16::from_le_bytes(bytes[pe + 24 + 68..pe + 24 + 70].try_into().unwrap());
    assert_eq!(subsystem, 2, "IMAGE_SUBSYSTEM_WINDOWS_GUI");
    let out = std::process::Command::new(&exe)
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("bitdepth open"), "{text}");
    let bad = std::process::Command::new(&exe)
        .arg("nonsense")
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown command"));
}
