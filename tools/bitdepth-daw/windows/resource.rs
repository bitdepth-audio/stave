//! The Windows resources `bitdepth.exe` carries, written as a compiled
//! resource file (`.res`) the MSVC linker takes as an input: the icon
//! Explorer and the taskbar show (`bloom.ico`) and the version
//! information of the file's Properties → Details. The format is small
//! and fixed, so it is written here instead of asking the Windows SDK's
//! resource compiler, which a build would first have to find.
//!
//! ```text
//! .res      an empty entry, then entries: header (sizes, type, name,
//!           flags, language), data, padding to 4 bytes
//! icon      one RT_ICON per image of the .ico, and an RT_GROUP_ICON
//!           directory naming them
//! version   RT_VERSION: VS_VERSIONINFO, a tree of length-prefixed nodes
//! ```

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
/// English (United States), Unicode: the one language the strings are in.
const LANGUAGE: u16 = 0x0409;
const CODEPAGE: u16 = 1200;

/// What the version information says.
pub struct Version<'a> {
    /// `major.minor.patch` (a pre-release or build suffix is ignored).
    pub version: &'a str,
    pub product: &'a str,
    pub company: &'a str,
    pub file_name: &'a str,
}

/// The `.res` file for an executable with `ico`'s images and `version`.
pub fn compile(ico: &[u8], version: &Version) -> Result<Vec<u8>, String> {
    let mut res = Vec::new();
    entry(&mut res, 0, 0, 0, &[]);
    let images = images(ico)?;
    let mut group = Vec::new();
    group.extend(
        [0u16, 1, images.len() as u16]
            .iter()
            .flat_map(|w| w.to_le_bytes()),
    );
    for (i, (dir, data)) in images.iter().enumerate() {
        let id = i as u16 + 1;
        entry(&mut res, RT_ICON, id, 0x1010, data);
        // The .ico directory entry, with the image's id where its file offset was.
        group.extend(&dir[..12]);
        group.extend(id.to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    entry(&mut res, RT_VERSION, 1, 0x0030, &version_info(version));
    Ok(res)
}

/// One resource: its header, its data, padded to a 4-byte boundary.
fn entry(res: &mut Vec<u8>, kind: u16, name: u16, memory_flags: u16, data: &[u8]) {
    let language = if kind == 0 { 0 } else { LANGUAGE };
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    for id in [kind, name] {
        res.extend(0xFFFFu16.to_le_bytes());
        res.extend(id.to_le_bytes());
    }
    res.extend(0u32.to_le_bytes());
    res.extend(memory_flags.to_le_bytes());
    res.extend(language.to_le_bytes());
    res.extend([0u8; 8]);
    res.extend(data);
    pad(res);
}

fn pad(bytes: &mut Vec<u8>) {
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
}

/// An image of an `.ico`: its 16-byte directory entry and its data.
type Image<'a> = (&'a [u8], &'a [u8]);

/// Each image of an `.ico`.
fn images(ico: &[u8]) -> Result<Vec<Image<'_>>, String> {
    let word = |at: usize| {
        ico.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let long = |at: usize| {
        ico.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    if (word(0), word(2)) != (Some(0), Some(1)) {
        return Err("not an .ico file".into());
    }
    (0..usize::from(word(4).unwrap_or(0)))
        .map(|i| {
            let at = 6 + 16 * i;
            let (len, offset) = long(at + 8).zip(long(at + 12)).ok_or("a short .ico")?;
            let data = ico.get(offset..offset + len).ok_or("a short .ico")?;
            Ok((&ico[at..at + 16], data))
        })
        .collect()
}

/// A VS_VERSIONINFO node: lengths, a kind (1: text, 0: binary), its key,
/// its value and its children, each part aligned to 4 bytes.
fn node(key: &str, value: &[u8], value_len: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut n = vec![0u8; 2];
    n.extend(value_len.to_le_bytes());
    n.extend(u16::from(text).to_le_bytes());
    n.extend(wide(key));
    pad(&mut n);
    n.extend(value);
    for child in children {
        pad(&mut n);
        n.extend(child);
    }
    let len = n.len() as u16;
    n[..2].copy_from_slice(&len.to_le_bytes());
    n
}

/// UTF-16, NUL-terminated.
fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn text(key: &str, value: &str) -> Vec<u8> {
    let value = wide(value);
    node(key, &value, (value.len() / 2) as u16, true, &[])
}

fn version_info(v: &Version) -> Vec<u8> {
    let mut parts = v
        .version
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|p| p.parse::<u16>().unwrap_or(0));
    let mut part = || u32::from(parts.next().unwrap_or(0));
    let (most, least) = (part() << 16 | part(), part() << 16);
    // VS_FIXEDFILEINFO: signature, structure version, file and product
    // versions, flags (none of a mask of 0x3F), VOS_NT_WINDOWS32, VFT_APP.
    let fixed: Vec<u8> = [
        0xFEEF_04BD,
        0x0001_0000,
        most,
        least,
        most,
        least,
        0x3F,
        0,
        0x0004_0004,
        1,
        0,
        0,
        0,
    ]
    .iter()
    .flat_map(|d: &u32| d.to_le_bytes())
    .collect();
    let strings = node(
        &format!("{LANGUAGE:04X}{CODEPAGE:04X}"),
        &[],
        0,
        true,
        &[
            text("CompanyName", v.company),
            text("FileDescription", v.product),
            text("FileVersion", v.version),
            text("InternalName", v.file_name),
            text("OriginalFilename", v.file_name),
            text("ProductName", v.product),
            text("ProductVersion", v.version),
        ],
    );
    let translation: Vec<u8> = [LANGUAGE, CODEPAGE]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    node(
        "VS_VERSION_INFO",
        &fixed,
        fixed.len() as u16,
        false,
        &[
            node("StringFileInfo", &[], 0, true, &[strings]),
            node(
                "VarFileInfo",
                &[],
                0,
                true,
                &[node("Translation", &translation, 4, false, &[])],
            ),
        ],
    )
}
