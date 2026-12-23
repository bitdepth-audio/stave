//! Bounded parser and writer for Steinberg VST3 preset containers.
//!
//! The container is deliberately independent of plugin hosting so format
//! discovery can be used by command line tools and browsers.

use std::io::{self, Read, Write};

use thiserror::Error;

const HEADER_LEN: usize = 48;
const MAX_CHUNK: usize = 64 * 1024 * 1024;
const MAX_CHUNKS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VstPreset {
    /// The 32 ASCII bytes identifying the VST3 class.
    pub class_id: [u8; 32],
    pub chunks: Vec<Chunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub id: [u8; 4],
    pub data: Vec<u8>,
}

impl VstPreset {
    pub fn chunk(&self, id: &[u8; 4]) -> Option<&[u8]> {
        self.chunks
            .iter()
            .find(|chunk| &chunk.id == id)
            .map(|c| c.data.as_slice())
    }

    pub fn component(&self) -> Option<&[u8]> {
        self.chunk(b"Comp")
    }
    pub fn controller(&self) -> Option<&[u8]> {
        self.chunk(b"Cont")
    }
    pub fn info(&self) -> Option<&[u8]> {
        self.chunk(b"Info")
    }

    pub fn read(mut reader: impl Read) -> Result<Self, Error> {
        let mut header = [0; HEADER_LEN];
        reader
            .read_exact(&mut header)
            .map_err(|_| Error::Truncated)?;
        if &header[..4] != b"VST3" {
            return Err(Error::BadMagic);
        }
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if version != 1 {
            return Err(Error::UnsupportedVersion(version));
        }
        let class_id: [u8; 32] = header[8..40].try_into().unwrap();
        if !class_id.iter().all(u8::is_ascii) {
            return Err(Error::InvalidClassId);
        }
        let list_offset = u64::from_le_bytes(header[40..48].try_into().unwrap());
        if list_offset < HEADER_LEN as u64 || list_offset > 1024 * 1024 {
            return Err(Error::InvalidOffset(list_offset));
        }
        let mut prefix = vec![0; list_offset as usize - HEADER_LEN];
        reader
            .read_exact(&mut prefix)
            .map_err(|_| Error::Truncated)?;
        let mut count_buf = [0; 4];
        reader
            .read_exact(&mut count_buf)
            .map_err(|_| Error::Truncated)?;
        let count = u32::from_le_bytes(count_buf);
        if count as usize > MAX_CHUNKS {
            return Err(Error::TooManyChunks(count));
        }
        let mut descriptors = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let mut d = [0; 20];
            reader.read_exact(&mut d).map_err(|_| Error::Truncated)?;
            descriptors.push((
                d[..4].try_into().unwrap(),
                u64::from_le_bytes(d[4..12].try_into().unwrap()),
                u64::from_le_bytes(d[12..20].try_into().unwrap()),
            ));
        }
        let mut chunks = Vec::with_capacity(count as usize);
        let mut cursor = list_offset + 4 + count as u64 * 20;
        for (id, offset, size) in descriptors {
            if size > MAX_CHUNK as u64 {
                return Err(Error::OversizedChunk(size));
            }
            if offset < cursor {
                return Err(Error::InvalidOffset(offset));
            }
            let mut skip = vec![0; (offset - cursor) as usize];
            reader.read_exact(&mut skip).map_err(|_| Error::Truncated)?;
            let mut data = vec![0; size as usize];
            reader.read_exact(&mut data).map_err(|_| Error::Truncated)?;
            cursor = offset + size;
            chunks.push(Chunk { id, data });
        }
        Ok(Self { class_id, chunks })
    }

    pub fn write(&self, mut writer: impl Write) -> Result<(), Error> {
        if self.chunks.len() > MAX_CHUNKS {
            return Err(Error::TooManyChunks(self.chunks.len() as u32));
        }
        writer.write_all(b"VST3")?;
        writer.write_all(&1u32.to_le_bytes())?;
        writer.write_all(&self.class_id)?;
        writer.write_all(&(HEADER_LEN as u64).to_le_bytes())?;
        writer.write_all(&(self.chunks.len() as u32).to_le_bytes())?;
        let mut offset = HEADER_LEN as u64 + 4 + self.chunks.len() as u64 * 20;
        for chunk in &self.chunks {
            if chunk.data.len() > MAX_CHUNK {
                return Err(Error::OversizedChunk(chunk.data.len() as u64));
            }
            writer.write_all(&chunk.id)?;
            writer.write_all(&offset.to_le_bytes())?;
            writer.write_all(&(chunk.data.len() as u64).to_le_bytes())?;
            offset += chunk.data.len() as u64;
        }
        for chunk in &self.chunks {
            writer.write_all(&chunk.data)?;
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("not a VST3 preset file")]
    BadMagic,
    #[error("preset file is truncated")]
    Truncated,
    #[error("unsupported VST3 preset version {0}")]
    UnsupportedVersion(u32),
    #[error("invalid non-ASCII VST3 class ID")]
    InvalidClassId,
    #[error("preset has {0} chunks; maximum is {MAX_CHUNKS}")]
    TooManyChunks(u32),
    #[error("preset chunk of {0} bytes exceeds the {MAX_CHUNK} byte limit")]
    OversizedChunk(u64),
    #[error("unexpected nonzero chunk offset {0}")]
    InvalidOffset(u64),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_and_controller_round_trip() {
        let preset = VstPreset {
            class_id: *b"0123456789abcdef0123456789abcdef",
            chunks: vec![
                Chunk {
                    id: *b"Comp",
                    data: b"state bytes".to_vec(),
                },
                Chunk {
                    id: *b"Cont",
                    data: b"controller bytes".to_vec(),
                },
            ],
        };
        let mut bytes = Vec::new();
        preset.write(&mut bytes).unwrap();
        let decoded = VstPreset::read(bytes.as_slice()).unwrap();
        assert_eq!(decoded, preset);
        assert_eq!(decoded.component(), Some(&b"state bytes"[..]));
        assert_eq!(decoded.controller(), Some(&b"controller bytes"[..]));
    }

    #[test]
    fn rejects_truncated_and_oversized_input() {
        assert!(matches!(
            VstPreset::read(b"VST3".as_slice()),
            Err(Error::Truncated)
        ));
        let mut bytes = vec![0; HEADER_LEN];
        bytes[..4].copy_from_slice(b"VST3");
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        bytes[40..48].copy_from_slice(&(HEADER_LEN as u64).to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(b"Comp");
        bytes.extend_from_slice(&72u64.to_le_bytes());
        bytes.extend_from_slice(&(MAX_CHUNK as u64 + 1).to_le_bytes());
        assert!(matches!(
            VstPreset::read(bytes.as_slice()),
            Err(Error::OversizedChunk(_))
        ));
    }
}
