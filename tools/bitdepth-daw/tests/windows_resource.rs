//! The bytes `windows/resource.rs` writes, on every platform: the
//! compiled resource file (`.res`) for a small `.ico` and a version,
//! read back entry by entry. `tests/windows_exe.rs` has Windows read
//! the linked result; this pins the format where no Windows runs.

#[path = "../windows/resource.rs"]
mod resource;

/// An `.ico` of two images: 16 × 16 at 32 bits (5 bytes of data) and
/// 32 × 32 at 8 bits (3 bytes), their data after the directory.
fn ico() -> Vec<u8> {
    let mut ico = vec![0, 0, 1, 0, 2, 0];
    // width, height, colours, reserved, planes, bits, size, offset
    ico.extend([16, 16, 0, 0, 1, 0, 32, 0, 5, 0, 0, 0, 38, 0, 0, 0]);
    ico.extend([32, 32, 0, 0, 1, 0, 8, 0, 3, 0, 0, 0, 43, 0, 0, 0]);
    ico.extend(b"AAAAA");
    ico.extend(b"BBB");
    ico
}

/// One entry of a `.res`: type, name, memory flags, language, data.
#[derive(Debug, PartialEq)]
struct Entry {
    kind: u16,
    name: u16,
    memory_flags: u16,
    language: u16,
    data: Vec<u8>,
}

fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn long(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Every entry of `res`, each checked against the header layout: data
/// size, a 32-byte header, type and name as 0xFFFF and an id, data
/// version, flags, language, version, characteristics, then the data,
/// padded to four bytes.
fn entries(res: &[u8]) -> Vec<Entry> {
    let mut all = Vec::new();
    let mut at = 0;
    while at < res.len() {
        assert_eq!(at % 4, 0, "an entry starts on a 4-byte boundary");
        let size = long(res, at) as usize;
        assert_eq!(long(res, at + 4), 32, "the header's size");
        assert_eq!(word(res, at + 8), 0xFFFF, "the type is an id");
        assert_eq!(word(res, at + 12), 0xFFFF, "the name is an id");
        assert_eq!(long(res, at + 16), 0, "data version");
        assert_eq!(&res[at + 24..at + 32], [0; 8], "version, characteristics");
        all.push(Entry {
            kind: word(res, at + 10),
            name: word(res, at + 14),
            memory_flags: word(res, at + 20),
            language: word(res, at + 22),
            data: res[at + 32..at + 32 + size].to_vec(),
        });
        at += 32 + size.next_multiple_of(4);
    }
    assert_eq!(at, res.len(), "the last entry is padded too");
    all
}

fn compiled(version: &str) -> Vec<Entry> {
    let version = resource::Version {
        version,
        product: "Bloom",
        company: "Bitdepth Audio",
        file_name: "Bloom.exe",
    };
    entries(&resource::compile(&ico(), &version).unwrap())
}

#[test]
fn the_icon_is_one_entry_per_image_and_a_group_that_names_them() {
    let res = compiled("1.2.3");
    assert_eq!(
        res[0],
        Entry {
            kind: 0,
            name: 0,
            memory_flags: 0,
            language: 0,
            data: vec![]
        },
        "a .res opens with an empty entry"
    );
    let icon = |name, data: &[u8]| Entry {
        kind: 3,
        name,
        memory_flags: 0x1010,
        language: 0x0409,
        data: data.to_vec(),
    };
    assert_eq!(res[1], icon(1, b"AAAAA"));
    assert_eq!(res[2], icon(2, b"BBB"));
    assert_eq!(
        res[3],
        Entry {
            kind: 14,
            name: 1,
            memory_flags: 0x1030,
            language: 0x0409,
            // GRPICONDIR: reserved, type 1 (icon), 2 images; then per
            // image the .ico entry's first 12 bytes (width, height,
            // colours, reserved, planes, bits, size) and its RT_ICON id.
            data: vec![
                0, 0, 1, 0, 2, 0, //
                16, 16, 0, 0, 1, 0, 32, 0, 5, 0, 0, 0, 1, 0, //
                32, 32, 0, 0, 1, 0, 8, 0, 3, 0, 0, 0, 2, 0,
            ],
        }
    );
    assert_eq!(res.len(), 5, "and the version information");
}

#[test]
fn the_version_opens_with_the_fixed_numbers() {
    let res = compiled("1.2.3-beta+7");
    let version = &res[4];
    assert_eq!(
        (
            version.kind,
            version.name,
            version.memory_flags,
            version.language
        ),
        (16, 1, 0x0030, 0x0409)
    );
    let v = &version.data;
    assert_eq!(usize::from(word(v, 0)), v.len(), "the root node's length");
    assert_eq!(word(v, 2), 52, "its value is a VS_FIXEDFILEINFO");
    assert_eq!(word(v, 4), 0, "binary");
    let key: Vec<u8> = "VS_VERSION_INFO\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(&v[6..6 + key.len()], key);
    // The value follows the key, aligned to four bytes.
    let fixed = (6 + key.len()).next_multiple_of(4);
    let fixed: Vec<u32> = (0..13).map(|i| long(v, fixed + 4 * i)).collect();
    assert_eq!(
        fixed,
        [
            0xFEEF_04BD, // signature
            0x0001_0000, // structure version
            0x0001_0002, // file version: 1.2
            0x0003_0000, // .3.0
            0x0001_0002, // product version: 1.2
            0x0003_0000, // .3.0
            0x3F,        // flags mask
            0,           // flags
            0x0004_0004, // VOS_NT_WINDOWS32
            1,           // VFT_APP
            0,
            0,
            0
        ]
    );
    // The strings are in the block Windows looks them up under.
    let block: Vec<u8> = "040904B0\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert!(v.windows(block.len()).any(|w| w == block));
    let said: Vec<u8> = "1.2.3-beta+7\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(
        v.windows(said.len()).filter(|w| *w == said).count(),
        2,
        "FileVersion and ProductVersion say the version as written"
    );
}

#[test]
fn a_file_that_is_no_icon_is_refused() {
    let version = resource::Version {
        version: "1.0.0",
        product: "Bloom",
        company: "Bitdepth Audio",
        file_name: "Bloom.exe",
    };
    assert!(resource::compile(b"\x89PNG\r\n", &version).is_err());
    let mut short = ico();
    short.truncate(40);
    assert!(resource::compile(&short, &version).is_err());
}
