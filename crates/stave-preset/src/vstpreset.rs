//! The `.vstpreset` container (VST3 SDK `PresetFile`), little-endian:
//!
//! ```text
//! "VST3" | i32 version = 1 | char[32] class id | i64 offset of the list
//! chunk data, back to back
//! "List" | i32 count | count × (char[4] id | i64 offset | i64 size)
//! ```
//!
//! Offsets are from the start of the file. The SDK writes `Comp` (the
//! component state), `Cont` (the controller state) and `Info` (XML
//! metadata, [`crate::MetaInfo`]), and readers skip ids they don't know.

use crate::{ClassId, Error, MetaInfo, MAX_FILE};

const HEADER_LEN: usize = 48;
const ENTRY_LEN: usize = 20;
/// Real files carry three or four chunks.
const MAX_CHUNKS: usize = 64;
const FORMAT: &str = "VST3 preset";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VstPreset {
    pub class_id: ClassId,
    pub chunks: Vec<Chunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub id: [u8; 4],
    pub data: Vec<u8>,
}

impl VstPreset {
    /// A preset of the component state and, when the plugin has one,
    /// the controller state, with `info` as its metadata.
    pub fn new(class_id: ClassId, comp: Vec<u8>, cont: Option<Vec<u8>>, info: &MetaInfo) -> Self {
        let mut chunks = vec![Chunk {
            id: *b"Comp",
            data: comp,
        }];
        if let Some(data) = cont {
            chunks.push(Chunk { id: *b"Cont", data });
        }
        chunks.push(Chunk {
            id: *b"Info",
            data: info.to_xml().into_bytes(),
        });
        Self { class_id, chunks }
    }

    /// The first chunk with this id.
    pub fn chunk(&self, id: &[u8; 4]) -> Option<&[u8]> {
        self.chunks
            .iter()
            .find(|c| &c.id == id)
            .map(|c| c.data.as_slice())
    }

    pub fn component(&self) -> Option<&[u8]> {
        self.chunk(b"Comp")
    }

    pub fn controller(&self) -> Option<&[u8]> {
        self.chunk(b"Cont")
    }

    /// The parsed `Info` chunk; `None` when the file has none.
    pub fn info(&self) -> Option<Result<MetaInfo, Error>> {
        self.chunk(b"Info").map(MetaInfo::parse)
    }

    /// Only the class id, from the first 48 bytes: enough to group a
    /// folder of presets by plugin without reading them whole.
    pub fn read_class_id(header: &[u8]) -> Result<ClassId, Error> {
        let header = header.get(..HEADER_LEN).ok_or(Error::Truncated)?;
        if &header[..4] != b"VST3" {
            return Err(Error::BadMagic(FORMAT));
        }
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if version != 1 {
            return Err(Error::UnsupportedVersion(FORMAT, version));
        }
        ClassId::from_ascii(header[8..40].try_into().unwrap())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_FILE {
            return Err(Error::TooLarge);
        }
        let class_id = Self::read_class_id(bytes)?;
        let list = u64::from_le_bytes(bytes[40..48].try_into().unwrap());
        let list = usize::try_from(list).map_err(|_| Error::OutOfBounds)?;
        let head = bytes.get(list..).ok_or(Error::OutOfBounds)?;
        let head = head.get(..8).ok_or(Error::Truncated)?;
        if &head[..4] != b"List" {
            return Err(Error::BadMagic("VST3 preset chunk list"));
        }
        let count = u32::from_le_bytes(head[4..8].try_into().unwrap());
        if count as usize > MAX_CHUNKS {
            return Err(Error::TooMany(count.into(), MAX_CHUNKS));
        }
        let entries = &bytes[list + 8..];
        let entries = entries
            .get(..count as usize * ENTRY_LEN)
            .ok_or(Error::Truncated)?;
        let mut chunks = Vec::with_capacity(count as usize);
        for e in entries.chunks_exact(ENTRY_LEN) {
            let offset = u64::from_le_bytes(e[4..12].try_into().unwrap());
            let size = u64::from_le_bytes(e[12..20].try_into().unwrap());
            let start = usize::try_from(offset).map_err(|_| Error::OutOfBounds)?;
            let len = usize::try_from(size).map_err(|_| Error::OutOfBounds)?;
            let end = start.checked_add(len).ok_or(Error::OutOfBounds)?;
            let data = bytes.get(start..end).ok_or(Error::OutOfBounds)?;
            chunks.push(Chunk {
                id: e[..4].try_into().unwrap(),
                data: data.to_vec(),
            });
        }
        Ok(Self { class_id, chunks })
    }

    /// The file, laid out as the SDK's `PresetFile` writes it.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        if self.chunks.len() > MAX_CHUNKS {
            return Err(Error::TooMany(self.chunks.len() as u64, MAX_CHUNKS));
        }
        let data: usize = self.chunks.iter().map(|c| c.data.len()).sum();
        let total = HEADER_LEN + data + 8 + self.chunks.len() * ENTRY_LEN;
        if total > MAX_FILE {
            return Err(Error::TooLarge);
        }
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"VST3");
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(self.class_id.as_ascii());
        out.extend_from_slice(&((HEADER_LEN + data) as i64).to_le_bytes());
        for c in &self.chunks {
            out.extend_from_slice(&c.data);
        }
        out.extend_from_slice(b"List");
        out.extend_from_slice(&(self.chunks.len() as i32).to_le_bytes());
        let mut offset = HEADER_LEN;
        for c in &self.chunks {
            out.extend_from_slice(&c.id);
            out.extend_from_slice(&(offset as i64).to_le_bytes());
            out.extend_from_slice(&(c.data.len() as i64).to_le_bytes());
            offset += c.data.len();
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class() -> ClassId {
        ClassId::from_ascii(*b"656182C9880681B7883B8369530DCC47").unwrap()
    }

    fn sample() -> VstPreset {
        let info = MetaInfo {
            name: Some("Warm & <Dark>".into()),
            plugin_name: Some("Tilt".into()),
            plugin_category: Some("Fx|EQ".into()),
            ..MetaInfo::default()
        };
        VstPreset::new(
            class(),
            b"STVE state".to_vec(),
            Some(b"ctl".to_vec()),
            &info,
        )
    }

    /// The bytes `PresetFile::savePreset` writes for a Comp chunk of
    /// "AB" and a Cont chunk of "C", built by hand from the SDK source.
    #[test]
    fn layout_matches_the_sdk() {
        let preset = VstPreset {
            class_id: class(),
            chunks: vec![
                Chunk {
                    id: *b"Comp",
                    data: b"AB".to_vec(),
                },
                Chunk {
                    id: *b"Cont",
                    data: b"C".to_vec(),
                },
            ],
        };
        let mut want = b"VST3\x01\x00\x00\x00".to_vec();
        want.extend_from_slice(b"656182C9880681B7883B8369530DCC47");
        want.extend_from_slice(&51u64.to_le_bytes());
        want.extend_from_slice(b"ABC");
        want.extend_from_slice(b"List\x02\x00\x00\x00");
        want.extend_from_slice(b"Comp");
        want.extend_from_slice(&48u64.to_le_bytes());
        want.extend_from_slice(&2u64.to_le_bytes());
        want.extend_from_slice(b"Cont");
        want.extend_from_slice(&50u64.to_le_bytes());
        want.extend_from_slice(&1u64.to_le_bytes());
        assert_eq!(preset.to_bytes().unwrap(), want);
        assert_eq!(VstPreset::parse(&want).unwrap(), preset);
        assert!(VstPreset::read_class_id(&want).unwrap().same(&class()));
    }

    #[test]
    fn round_trips_with_info() {
        let preset = sample();
        let bytes = preset.to_bytes().unwrap();
        let back = VstPreset::parse(&bytes).unwrap();
        assert_eq!(back, preset);
        assert_eq!(back.component(), Some(&b"STVE state"[..]));
        assert_eq!(back.controller(), Some(&b"ctl"[..]));
        let info = back.info().unwrap().unwrap();
        assert_eq!(info.name.as_deref(), Some("Warm & <Dark>"));
        assert_eq!(info.plugin_name.as_deref(), Some("Tilt"));
    }

    #[test]
    fn refuses_malformed_files_by_name() {
        let bytes = sample().to_bytes().unwrap();
        assert_eq!(VstPreset::parse(&bytes[..20]), Err(Error::Truncated));
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert_eq!(VstPreset::parse(&bad), Err(Error::BadMagic(FORMAT)));
        let mut bad = bytes.clone();
        bad[4] = 2;
        assert_eq!(
            VstPreset::parse(&bad),
            Err(Error::UnsupportedVersion(FORMAT, 2))
        );
        let mut bad = bytes.clone();
        bad[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(VstPreset::parse(&bad), Err(Error::OutOfBounds));
        // The Comp entry's size runs past the end of the file.
        let list = bytes.len() - 8 - 3 * ENTRY_LEN;
        let mut bad = bytes.clone();
        bad[list + 8 + 12..list + 8 + 20].copy_from_slice(&(1u64 << 40).to_le_bytes());
        assert_eq!(VstPreset::parse(&bad), Err(Error::OutOfBounds));
        let mut bad = bytes;
        bad[list + 4..list + 8].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(
            VstPreset::parse(&bad),
            Err(Error::TooMany(1000, MAX_CHUNKS))
        );
    }

    #[test]
    fn mutational_fuzz_never_panics() {
        let valid = sample().to_bytes().unwrap();
        let iters = if cfg!(miri) { 40 } else { 50_000 };
        let mut rng: u64 = 0x9E3779B97F4A7C15;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for _ in 0..iters {
            let mut mutant = valid.clone();
            for _ in 0..=(next() % 4) {
                let i = (next() as usize) % mutant.len();
                mutant[i] = (next() & 0xff) as u8;
            }
            if next() % 4 == 0 {
                mutant.truncate((next() as usize) % (mutant.len() + 1));
            }
            if let Ok(p) = VstPreset::parse(&mutant) {
                let _ = p.info();
                let again = VstPreset::parse(&p.to_bytes().unwrap()).unwrap();
                assert_eq!(again, p, "parse ∘ write is the identity");
            }
        }
    }
}
