//! Four-character codes: CoreAudio's selectors and many of its `OSStatus`
//! errors are big-endian ASCII packed into a `u32`.

/// Packs `b"abcd"` into the `u32` CoreAudio uses for `'abcd'`.
pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

/// Renders a status or selector as `'abcd'` when all four bytes are
/// printable ASCII, otherwise as a decimal number.
pub fn describe(code: i32) -> String {
    let bytes = (code as u32).to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        format!("'{}' ({code})", String::from_utf8_lossy(&bytes))
    } else {
        code.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_big_endian() {
        assert_eq!(fourcc(b"glob"), 0x676C_6F62);
        assert_eq!(fourcc(b"oswg"), 0x6F73_7767);
    }

    #[test]
    fn describes_printable_and_numeric() {
        let dat = fourcc(b"!dat") as i32;
        assert_eq!(describe(dat), format!("'!dat' ({dat})"));
        assert_eq!(describe(-50), "-50");
        assert_eq!(describe(0), "0");
    }
}
