//! VST3 class ids as `.vstpreset` stores them: 32 ASCII hex digits.

use std::fmt;

use crate::Error;

/// A VST3 class id in its preset-file form. `FUID::toString` prints the
/// four words of `INLINE_UID(l1, l2, l3, l4)` as `%08X` each on every
/// platform (Windows' COM byte order cancels out), which is the hex of
/// the TUID bytes in their non-Windows (big-endian word) layout.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClassId([u8; 32]);

impl ClassId {
    /// Parses the 32 bytes of a preset header. Hex digits of either case
    /// are accepted and kept as written; compare with [`ClassId::same`].
    pub fn from_ascii(bytes: [u8; 32]) -> Result<Self, Error> {
        if bytes.iter().all(u8::is_ascii_hexdigit) {
            Ok(Self(bytes))
        } else {
            Err(Error::InvalidClassId)
        }
    }

    /// The id of a TUID in the non-Windows layout (`stave_vst3::ids`).
    pub fn from_tuid(tuid: [u8; 16]) -> Self {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut out = [0; 32];
        for (i, b) in tuid.iter().enumerate() {
            out[2 * i] = HEX[(b >> 4) as usize];
            out[2 * i + 1] = HEX[(b & 0xf) as usize];
        }
        Self(out)
    }

    /// The TUID bytes in the non-Windows layout.
    pub fn tuid(&self) -> [u8; 16] {
        let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
        let mut out = [0; 16];
        for (i, b) in out.iter_mut().enumerate() {
            *b = digit(self.0[2 * i]) << 4 | digit(self.0[2 * i + 1]);
        }
        out
    }

    pub fn as_ascii(&self) -> &[u8; 32] {
        &self.0
    }

    /// Equal ignoring the case of the hex digits.
    pub fn same(&self, other: &ClassId) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }

    /// The component class id of a VST3 plugin that replaces the VST2
    /// plugin `fx_id` named `name`, by the convention Steinberg's VST2
    /// wrapper and JUCE share: `"VST"`, the four-byte id, then the first
    /// nine bytes of the lowercased name, zero padded.
    pub fn vst2_replacement(fx_id: u32, name: &str) -> Self {
        let mut tuid = [0; 16];
        tuid[..3].copy_from_slice(b"VST");
        tuid[3..7].copy_from_slice(&fx_id.to_be_bytes());
        for (slot, b) in tuid[7..].iter_mut().zip(name.bytes()) {
            *slot = b.to_ascii_lowercase();
        }
        Self::from_tuid(tuid)
    }

    /// The VST2 id this class replaces, when it follows
    /// [`ClassId::vst2_replacement`]. A `.fxp` or `.fxb` loads into a
    /// plugin only when this equals the file's `fxID`.
    pub fn vst2_id(&self) -> Option<u32> {
        let tuid = self.tuid();
        (&tuid[..3] == b"VST").then(|| u32::from_be_bytes([tuid[3], tuid[4], tuid[5], tuid[6]]))
    }
}

impl fmt::Display for ClassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Always ASCII: from_ascii and from_tuid only admit hex digits.
        f.write_str(std::str::from_utf8(&self.0).unwrap_or("?"))
    }
}

impl fmt::Debug for ClassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClassId({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuid_hex_round_trips() {
        let tuid = [
            0x65, 0x61, 0x82, 0xc9, 0x88, 0x06, 0x81, 0xb7, 0x88, 0x3b, 0x83, 0x69, 0x53, 0x0d,
            0xcc, 0x47,
        ];
        let id = ClassId::from_tuid(tuid);
        assert_eq!(id.to_string(), "656182C9880681B7883B8369530DCC47");
        assert_eq!(id.tuid(), tuid);
        let lower = ClassId::from_ascii(*b"656182c9880681b7883b8369530dcc47").unwrap();
        assert!(lower.same(&id));
        assert_eq!(id.vst2_id(), None);
        assert_eq!(
            ClassId::from_ascii(*b"656182C9880681B7883B8369530DCC4G"),
            Err(Error::InvalidClassId)
        );
    }

    /// JUCE's `getUUIDForVST2ID` for id 'Abcd' and name "MyPluginName"
    /// prints 565354 41626364 6D79706C7567696E6E: lowercased, nine bytes.
    #[test]
    fn vst2_replacement_follows_the_wrapper_convention() {
        let fx_id = u32::from_be_bytes(*b"Abcd");
        let id = ClassId::vst2_replacement(fx_id, "MyPluginName");
        assert_eq!(id.to_string(), "565354416263646D79706C7567696E6E");
        assert_eq!(id.vst2_id(), Some(fx_id));
        let short = ClassId::vst2_replacement(fx_id, "EQ");
        assert_eq!(short.to_string(), "56535441626364657100000000000000");
    }
}
