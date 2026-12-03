//! One string value from a bundle's XML `Info.plist`.

use std::path::Path;

use super::info::BITDEPTH_VENDOR;

/// The reverse-DNS domain of Bitdepth's bundle identifiers.
const BITDEPTH_DOMAIN: &str = "audio.bitdepth.";

/// The string under `<key>key</key>` in `bundle`'s `Contents/Info.plist`,
/// for an XML plist. `None` for a missing key or file, or a binary plist.
pub fn string(bundle: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
    let tag = format!("<key>{key}</key>");
    let rest = &text[text.find(&tag)? + tag.len()..];
    let rest = rest.trim_start().strip_prefix("<string>")?;
    Some(rest[..rest.find("</string>")?].trim().to_string())
}

/// The vendor a bundle's identifier names: Bitdepth's domain, or none
/// (a plist names no vendor otherwise).
pub fn vendor(bundle: &Path) -> String {
    match string(bundle, "CFBundleIdentifier") {
        Some(id) if id.starts_with(BITDEPTH_DOMAIN) => BITDEPTH_VENDOR.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_string_key() {
        let dir = std::env::temp_dir().join(format!("bitdepth-plist-{}.vst3", std::process::id()));
        std::fs::create_dir_all(dir.join("Contents")).unwrap();
        std::fs::write(
            dir.join("Contents/Info.plist"),
            "<dict>\n  <key>CFBundleIdentifier</key>\n  <string>audio.bitdepth.x.vst3</string>\n</dict>",
        )
        .unwrap();
        assert_eq!(
            string(&dir, "CFBundleIdentifier").as_deref(),
            Some("audio.bitdepth.x.vst3")
        );
        assert_eq!(string(&dir, "CFBundleName"), None);
        assert_eq!(vendor(&dir), BITDEPTH_VENDOR);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
