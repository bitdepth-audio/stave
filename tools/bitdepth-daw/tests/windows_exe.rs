//! The Windows executable as Explorer and a terminal meet it
//! (`build.rs`, `windows/resource.rs`, `src/console.rs`): Windows itself
//! reads back the version information and makes the icon, the file is a
//! GUI-subsystem program (double-clicking it opens no console window),
//! it still prints its usage to a caller that gave it a pipe, and
//! started in a console with no streams of its own it prints on that
//! console (a console this test makes: no desktop is needed).
//!
//! `BLOOM_BIN` checks another binary (a packaged build) instead.

#![cfg(windows)]

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, FreeLibrary, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, GetObjectW, BITMAP};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, VS_FIXEDFILEINFO,
};
use windows_sys::Win32::System::Console::{
    AllocConsole, FreeConsole, GenerateConsoleCtrlEvent, GetConsoleScreenBufferInfo,
    GetConsoleWindow, ReadConsoleOutputCharacterW, SetConsoleCtrlHandler,
    CONSOLE_SCREEN_BUFFER_INFO, COORD, CTRL_C_EVENT,
};
use windows_sys::Win32::System::LibraryLoader::{
    FindResourceW, LoadLibraryExW, LoadResource, LockResource, SizeofResource,
    LOAD_LIBRARY_AS_DATAFILE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject, PROCESS_INFORMATION,
    STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, GetIconInfo, LookupIconIdFromDirectoryEx, ShowWindow,
    ICONINFO, LR_DEFAULTCOLOR, SW_HIDE,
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

/// The file's version information block and what Windows finds in it
/// under `key`: a pointer into the block and a length.
fn version_value(file: &Path, key: &str) -> Option<(Vec<u8>, *const u8, usize)> {
    let path = wide(file.as_os_str());
    // SAFETY: `path` is NUL-terminated; the buffer is as long as the
    // size Windows asked for; VerQueryValueW points into that buffer,
    // which is returned with the pointer (a Vec's storage does not move
    // with it).
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut info = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, info.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let key = wide(key.as_ref());
        let (mut value, mut len) = (std::ptr::null_mut(), 0u32);
        if VerQueryValueW(info.as_ptr().cast(), key.as_ptr(), &mut value, &mut len) == 0 {
            return None;
        }
        Some((info, value.cast::<u8>().cast_const(), len as usize))
    }
}

/// One string of the file's version information, as Windows reads it.
fn version_string(file: &Path, name: &str) -> Option<String> {
    let (_info, text, len) = version_value(file, &format!(r"\StringFileInfo\040904B0\{name}"))?;
    // SAFETY: a string value is `len` UTF-16 units inside `_info`, alive here.
    let units = unsafe { std::slice::from_raw_parts(text.cast::<u16>(), len) };
    Some(
        String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .to_string(),
    )
}

/// The file's fixed version numbers (`VS_FIXEDFILEINFO`), as Windows reads them.
fn fixed_version(file: &Path) -> Option<VS_FIXEDFILEINFO> {
    let (_info, fixed, len) = version_value(file, r"\")?;
    assert_eq!(len, size_of::<VS_FIXEDFILEINFO>());
    // SAFETY: the root value is a VS_FIXEDFILEINFO inside `_info`, alive
    // here; read unaligned, as a byte buffer promises no alignment.
    Some(unsafe { fixed.cast::<VS_FIXEDFILEINFO>().read_unaligned() })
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
    // The numbers Explorer sorts and installers compare by.
    let fixed = fixed_version(&exe).expect("a VS_FIXEDFILEINFO");
    let part = |name: &str| -> u32 { name.parse().unwrap() };
    let (major, minor, patch) = (
        part(env!("CARGO_PKG_VERSION_MAJOR")),
        part(env!("CARGO_PKG_VERSION_MINOR")),
        part(env!("CARGO_PKG_VERSION_PATCH")),
    );
    assert_eq!(fixed.dwSignature, 0xFEEF_04BD);
    assert_eq!(
        (fixed.dwFileVersionMS, fixed.dwFileVersionLS),
        (major << 16 | minor, patch << 16),
        "the file version's numbers"
    );
    assert_eq!(
        (fixed.dwProductVersionMS, fixed.dwProductVersionLS),
        (major << 16 | minor, patch << 16),
        "the product version's numbers"
    );
    assert_eq!(
        fixed.dwFileFlags & fixed.dwFileFlagsMask,
        0,
        "no debug or pre-release flag"
    );
    assert_eq!(fixed.dwFileType, 1, "VFT_APP");
}

/// The icon Windows makes for `side` pixels from the executable's icon
/// group 1, the way Explorer and the taskbar do: the group directory
/// picks the image, the image's resource becomes the icon. Its width.
fn icon_from_the_group(side: i32) -> i32 {
    let path = wide(bloom_bin().as_os_str());
    // SAFETY: the file is mapped as data only (no code runs); integer
    // resource names and types are passed as their MAKEINTRESOURCE form;
    // each resource pointer is inside the mapped module, which is freed
    // after the last use; the icon and its two bitmaps are destroyed.
    unsafe {
        let module = LoadLibraryExW(
            path.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE,
        );
        assert!(!module.is_null(), "{}", std::io::Error::last_os_error());
        let id = std::ptr::without_provenance::<u16>;
        // RT_GROUP_ICON (14) named 1.
        let group = FindResourceW(module, id(1), id(14));
        assert!(
            !group.is_null(),
            "no icon group 1 in {}",
            bloom_bin().display()
        );
        let directory = LockResource(LoadResource(module, group));
        assert!(!directory.is_null());
        let image_id =
            LookupIconIdFromDirectoryEx(directory.cast(), 1, side, side, LR_DEFAULTCOLOR);
        assert_ne!(image_id, 0, "the group names no image for {side} px");
        // RT_ICON (3), the image the group named.
        let image = FindResourceW(module, id(image_id as usize), id(3));
        assert!(
            !image.is_null(),
            "the group names image {image_id}, which the file does not carry"
        );
        let bits = LockResource(LoadResource(module, image));
        let icon = CreateIconFromResourceEx(
            bits.cast(),
            SizeofResource(module, image),
            1,
            0x0003_0000,
            side,
            side,
            LR_DEFAULTCOLOR,
        );
        assert!(
            !icon.is_null(),
            "image {image_id} is no icon: {}",
            std::io::Error::last_os_error()
        );
        let mut info: ICONINFO = std::mem::zeroed();
        assert_ne!(GetIconInfo(icon, &mut info), 0);
        let mut bitmap: BITMAP = std::mem::zeroed();
        let read = GetObjectW(
            info.hbmMask,
            size_of::<BITMAP>() as i32,
            (&raw mut bitmap).cast(),
        );
        assert_ne!(read, 0);
        DeleteObject(info.hbmMask);
        DeleteObject(info.hbmColor);
        DestroyIcon(icon);
        FreeLibrary(module);
        bitmap.bmWidth
    }
}

#[test]
fn the_executable_carries_an_icon_windows_can_load_at_each_size() {
    // The sizes Explorer's lists, the taskbar and large tiles ask for.
    for side in [16, 32, 48, 256] {
        assert_eq!(
            icon_from_the_group(side),
            side,
            "the {side} px icon's width"
        );
    }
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

/// A console of this process's own with nothing on it yet: what a
/// terminal is to the programs started in it. (A window nobody sees in
/// a session without a desktop; hidden at once where there is one.)
struct Console {
    screen: HANDLE,
}

impl Console {
    fn new() -> Console {
        let name = wide("CONOUT$".as_ref());
        // SAFETY: this process leaves whatever console it had and makes
        // its own; `name` is NUL-terminated; the handle is closed in
        // `Drop`.
        unsafe {
            FreeConsole();
            assert_ne!(
                AllocConsole(),
                0,
                "this session gives a process no console: {}",
                std::io::Error::last_os_error()
            );
            ShowWindow(GetConsoleWindow(), SW_HIDE);
            let screen = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            assert_ne!(
                screen,
                INVALID_HANDLE_VALUE,
                "{}",
                std::io::Error::last_os_error()
            );
            Console { screen }
        }
    }

    /// Everything printed on the console so far, a line per row.
    fn text(&self) -> String {
        // SAFETY: the console's screen buffer, open for reading; each
        // row is read into a buffer as wide as the screen.
        unsafe {
            let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            assert_ne!(GetConsoleScreenBufferInfo(self.screen, &mut info), 0);
            let mut row = vec![0u16; info.dwSize.X as usize];
            let mut text = String::new();
            for y in 0..=info.dwCursorPosition.Y {
                let mut read = 0;
                ReadConsoleOutputCharacterW(
                    self.screen,
                    row.as_mut_ptr(),
                    row.len() as u32,
                    COORD { X: 0, Y: y },
                    &mut read,
                );
                text.push_str(String::from_utf16_lossy(&row[..read as usize]).trim_end());
                text.push('\n');
            }
            text
        }
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: the handle `new` opened, and this process's console.
        unsafe {
            CloseHandle(self.screen);
            FreeConsole();
        }
    }
}

/// A program started the way a terminal starts one: in this process's
/// console, with no standard streams handed to it.
struct Started(PROCESS_INFORMATION);

impl Started {
    fn new(exe: &Path, args: &str) -> Started {
        let mut line = wide(format!("\"{}\" {args}", exe.display()).as_ref());
        // SAFETY: a NUL-terminated, writable command line; a zeroed
        // STARTUPINFOW of its own size asks for nothing (no standard
        // handles, no window placement); the handles are closed in `Drop`.
        unsafe {
            let startup = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                ..std::mem::zeroed()
            };
            let mut process: PROCESS_INFORMATION = std::mem::zeroed();
            let made = CreateProcessW(
                std::ptr::null(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
                std::ptr::null(),
                &startup,
                &mut process,
            );
            assert_ne!(made, 0, "{}", std::io::Error::last_os_error());
            Started(process)
        }
    }

    /// Its exit code, once it has ended within `limit`.
    fn ended(&self, limit: Duration) -> Option<u32> {
        // SAFETY: the live process handle this owns.
        unsafe {
            if WaitForSingleObject(self.0.hProcess, limit.as_millis() as u32) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0;
            assert_ne!(GetExitCodeProcess(self.0.hProcess, &mut code), 0);
            Some(code)
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: the handles `CreateProcessW` gave; a process that has
        // ended is not harmed by being ended again.
        unsafe {
            TerminateProcess(self.0.hProcess, 1);
            CloseHandle(self.0.hThread);
            CloseHandle(self.0.hProcess);
        }
    }
}

/// This process sits out the Ctrl+C it sends its console.
unsafe extern "system" fn sit_out(_event: u32) -> i32 {
    1
}

#[test]
fn started_from_a_console_it_prints_there_and_ctrl_c_ends_a_headless_run() {
    let exe = bloom_bin();
    let console = Console::new();
    let minute = Duration::from_secs(60);

    // A GUI program has no streams of its own: what it prints reaches
    // the console only because it attaches to it (`console::attach`).
    assert_eq!(Started::new(&exe, "--help").ended(minute), Some(0));
    let text = console.text();
    assert!(
        text.contains("bitdepth open"),
        "the console shows: {text:?}"
    );
    assert_eq!(Started::new(&exe, "nonsense").ended(minute), Some(1));
    let text = console.text();
    assert!(
        text.contains("unknown command"),
        "the console shows: {text:?}"
    );
    // cmd does not wait for a GUI program or keep its exit code;
    // `start /wait` does both (what the README says to use): the exit
    // code is cmd's errorlevel after it.
    let waited = Started::new(
        Path::new(&std::env::var("ComSpec").expect("ComSpec")),
        &format!(
            "/d /v:on /c start /wait \"\" \"{}\" devices --nonsense & exit !errorlevel!",
            exe.display()
        ),
    );
    assert_eq!(
        waited.ended(minute),
        Some(1),
        "start /wait hands back the exit code"
    );
    let text = console.text();
    assert!(
        text.contains("unexpected argument"),
        "the console shows: {text:?}"
    );

    // A headless run prints there too, and is one of the console's
    // programs: Ctrl+C in that console ends it.
    // (Ctrl+C handling is inherited: a test runner may start this
    // process with it switched off, a terminal never does.)
    // SAFETY: restores this process's default handling of Ctrl+C.
    unsafe { SetConsoleCtrlHandler(None, 0) };
    let scratch = std::env::temp_dir().join(format!("bloom-console-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let headless = Started::new(
        &exe,
        &format!(
            "open --headless --no-audio --port 0 --profile \"{0}\\profile\" --project \"{0}\\project\"",
            scratch.display()
        ),
    );
    let began = Instant::now();
    while bitdepth_daw::api::announced_port(&console.text()).is_none() {
        assert_eq!(
            headless.ended(Duration::from_millis(50)),
            None,
            "Bloom exited while starting; the console shows: {:?}",
            console.text()
        );
        assert!(
            began.elapsed() < minute,
            "no announcement on the console: {:?}",
            console.text()
        );
    }
    // SAFETY: a handler that only returns; the event goes to every
    // program attached to this process's console (group 0).
    unsafe {
        assert_ne!(SetConsoleCtrlHandler(Some(sit_out), 1), 0);
        assert_ne!(GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0), 0);
    }
    let code = headless.ended(Duration::from_secs(10));
    println!("after Ctrl+C the headless run ended with {code:?}");
    assert!(
        code.is_some(),
        "Ctrl+C in its console did not end a headless Bloom"
    );
}
