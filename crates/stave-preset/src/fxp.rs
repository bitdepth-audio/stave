//! VST2 preset files (`vstfxstore.h`), big-endian:
//!
//! ```text
//! .fxp  "CcnK" | i32 byteSize | fxMagic | i32 version | i32 fxID | i32 fxVersion
//!       | i32 numParams | char[28] prgName | params or chunk
//!       fxMagic "FxCk": numParams × f32       "FPCh": i32 size | size bytes
//! .fxb  "CcnK" | i32 byteSize | fxMagic | i32 version | i32 fxID | i32 fxVersion
//!       | i32 numPrograms | i32 currentProgram (version 2) | reserved, to 156 bytes
//!       fxMagic "FxBk": numPrograms × .fxp   "FBCh": i32 size | size bytes
//! ```
//!
//! `byteSize` is not trusted (writers disagree on it); every other
//! length is checked against the file.

use crate::{Error, MAX_FILE};

const PROGRAM_HEADER: usize = 56;
const BANK_HEADER: usize = 156;
/// The VST2 SDK caps a plugin at a few thousand parameters and programs.
const MAX_ITEMS: usize = 1 << 16;
const FORMAT: &str = "VST2 preset (.fxp/.fxb)";

#[derive(Debug, Clone, PartialEq)]
pub enum FxPreset {
    Program {
        fx_id: u32,
        fx_version: u32,
        program: FxProgram,
    },
    Bank {
        fx_id: u32,
        fx_version: u32,
        /// `currentProgram` of a version 2 bank.
        current: Option<u32>,
        /// `FxBk`: one entry per program. `FBCh`: the opaque bank chunk.
        programs: Result<Vec<FxProgram>, Vec<u8>>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FxProgram {
    pub name: String,
    pub data: FxData,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FxData {
    /// `FxCk`: normalized parameter values.
    Params(Vec<f32>),
    /// `FPCh`: the plugin's opaque chunk.
    Chunk(Vec<u8>),
}

impl FxPreset {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_FILE {
            return Err(Error::TooLarge);
        }
        let mut r = Reader(bytes);
        if r.take(4)? != b"CcnK" {
            return Err(Error::BadMagic(FORMAT));
        }
        r.u32()?;
        let magic: [u8; 4] = r.take(4)?.try_into().unwrap();
        match &magic {
            b"FxCk" | b"FPCh" => {
                let (fx_id, fx_version, program) = program_body(&mut r, &magic)?;
                Ok(FxPreset::Program {
                    fx_id,
                    fx_version,
                    program,
                })
            }
            b"FxBk" | b"FBCh" => {
                let version = r.u32()?;
                let fx_id = r.u32()?;
                let fx_version = r.u32()?;
                let count = r.count()?;
                let current = r.u32()?;
                r.take(BANK_HEADER - 32)?;
                let current = (version >= 2).then_some(current);
                let programs = if &magic == b"FBCh" {
                    let size = r.count_bytes()?;
                    Err(r.take(size)?.to_vec())
                } else {
                    let mut programs = Vec::with_capacity(count.min(1024));
                    for _ in 0..count {
                        if r.take(4)? != b"CcnK" {
                            return Err(Error::BadMagic(FORMAT));
                        }
                        r.u32()?;
                        let magic: [u8; 4] = r.take(4)?.try_into().unwrap();
                        if &magic != b"FxCk" && &magic != b"FPCh" {
                            return Err(Error::BadMagic(FORMAT));
                        }
                        programs.push(program_body(&mut r, &magic)?.2);
                    }
                    Ok(programs)
                };
                Ok(FxPreset::Bank {
                    fx_id,
                    fx_version,
                    current,
                    programs,
                })
            }
            _ => Err(Error::BadMagic(FORMAT)),
        }
    }

    pub fn fx_id(&self) -> u32 {
        match self {
            FxPreset::Program { fx_id, .. } | FxPreset::Bank { fx_id, .. } => *fx_id,
        }
    }

    /// The program in `.fxp` form, for writing back out.
    pub fn program_bytes(fx_id: u32, fx_version: u32, program: &FxProgram) -> Vec<u8> {
        let (magic, count, body) = match &program.data {
            FxData::Params(p) => (
                b"FxCk",
                p.len(),
                p.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>(),
            ),
            FxData::Chunk(c) => {
                let mut body = (c.len() as u32).to_be_bytes().to_vec();
                body.extend_from_slice(c);
                (b"FPCh", 0, body)
            }
        };
        let mut out = Vec::with_capacity(PROGRAM_HEADER + body.len());
        out.extend_from_slice(b"CcnK");
        out.extend_from_slice(&((PROGRAM_HEADER - 8 + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(magic);
        for v in [1, fx_id, fx_version, count as u32] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        let mut name = [0u8; 28];
        // 27 bytes and a terminating zero, cut on a character boundary.
        let mut end = program.name.len().min(27);
        while !program.name.is_char_boundary(end) {
            end -= 1;
        }
        name[..end].copy_from_slice(&program.name.as_bytes()[..end]);
        out.extend_from_slice(&name);
        out.extend_from_slice(&body);
        out
    }
}

/// The `VstW` block that wraps VST2 state for a VST3 plugin replacing
/// that VST2 plugin (`IComponent::setState`): the form Steinberg's VST2
/// wrapper writes and JUCE's `loadVST2CompatibleState` reads.
/// `"VstW" | i32 header size = 8 | i32 version = 1 | i32 bypass`, then
/// the `.fxp` or `.fxb` bytes.
pub fn vstw_wrap(fx: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + fx.len());
    out.extend_from_slice(b"VstW");
    for v in [8u32, 1, 0] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(fx);
    out
}

/// One program after its `fxMagic`.
fn program_body(r: &mut Reader, magic: &[u8; 4]) -> Result<(u32, u32, FxProgram), Error> {
    r.u32()?;
    let fx_id = r.u32()?;
    let fx_version = r.u32()?;
    let count = r.count()?;
    let raw = r.take(28)?;
    let len = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let name = String::from_utf8_lossy(&raw[..len]).into_owned();
    let data = if magic == b"FxCk" {
        let bytes = r.take(count.checked_mul(4).ok_or(Error::Truncated)?)?;
        FxData::Params(
            bytes
                .chunks_exact(4)
                .map(|b| f32::from_be_bytes(b.try_into().unwrap()))
                .collect(),
        )
    } else {
        let size = r.count_bytes()?;
        FxData::Chunk(r.take(size)?.to_vec())
    };
    Ok((fx_id, fx_version, FxProgram { name, data }))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.0.len() {
            return Err(Error::Truncated);
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// A parameter or program count.
    fn count(&mut self) -> Result<usize, Error> {
        let n = self.u32()?;
        if n as usize > MAX_ITEMS {
            return Err(Error::TooMany(n.into(), MAX_ITEMS));
        }
        Ok(n as usize)
    }

    /// A chunk size, which must fit in what is left.
    fn count_bytes(&mut self) -> Result<usize, Error> {
        let n = self.u32()? as usize;
        if n > self.0.len() {
            return Err(Error::Truncated);
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: u32 = u32::from_be_bytes(*b"Abcd");

    fn bank(magic: &[u8; 4], version: u32, count: u32, body: &[u8]) -> Vec<u8> {
        let mut out = b"CcnK".to_vec();
        out.extend_from_slice(&((BANK_HEADER - 8 + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(magic);
        for v in [version, ID, 3, count, 1] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.resize(BANK_HEADER, 0);
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn programs_round_trip() {
        for data in [
            FxData::Params(vec![0.0, 0.5, 1.0]),
            FxData::Chunk(b"opaque".to_vec()),
        ] {
            let program = FxProgram {
                name: "Lead".into(),
                data,
            };
            let bytes = FxPreset::program_bytes(ID, 7, &program);
            assert_eq!(
                FxPreset::parse(&bytes).unwrap(),
                FxPreset::Program {
                    fx_id: ID,
                    fx_version: 7,
                    program
                }
            );
        }
        // The name field is 28 bytes with a terminating zero.
        let long = FxProgram {
            name: "é".repeat(20),
            data: FxData::Params(vec![]),
        };
        match FxPreset::parse(&FxPreset::program_bytes(ID, 1, &long)).unwrap() {
            FxPreset::Program { program, .. } => assert_eq!(program.name, "é".repeat(13)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reads_both_bank_forms() {
        let p = FxProgram {
            name: "One".into(),
            data: FxData::Params(vec![0.25]),
        };
        let mut body = FxPreset::program_bytes(ID, 3, &p);
        body.extend(FxPreset::program_bytes(ID, 3, &p));
        let fxb = FxPreset::parse(&bank(b"FxBk", 2, 2, &body)).unwrap();
        assert_eq!(
            fxb,
            FxPreset::Bank {
                fx_id: ID,
                fx_version: 3,
                current: Some(1),
                programs: Ok(vec![p.clone(), p]),
            }
        );
        let mut chunk = 4u32.to_be_bytes().to_vec();
        chunk.extend_from_slice(b"BANK");
        let fbch = FxPreset::parse(&bank(b"FBCh", 1, 0, &chunk)).unwrap();
        assert_eq!(fbch.fx_id(), ID);
        assert!(matches!(
            fbch,
            FxPreset::Bank { current: None, programs: Err(c), .. } if c == b"BANK"
        ));
    }

    #[test]
    fn refuses_malformed_files_by_name() {
        let p = FxProgram {
            name: "x".into(),
            data: FxData::Chunk(b"abc".to_vec()),
        };
        let bytes = FxPreset::program_bytes(ID, 1, &p);
        assert_eq!(FxPreset::parse(&bytes[..10]), Err(Error::Truncated));
        assert_eq!(
            FxPreset::parse(&bytes[..bytes.len() - 1]),
            Err(Error::Truncated)
        );
        let mut bad = bytes.clone();
        bad[8..12].copy_from_slice(b"Nope");
        assert_eq!(FxPreset::parse(&bad), Err(Error::BadMagic(FORMAT)));
        let huge = bank(b"FxBk", 1, u32::MAX, &[]);
        assert_eq!(
            FxPreset::parse(&huge),
            Err(Error::TooMany(u32::MAX.into(), MAX_ITEMS))
        );
        // A bank declaring more programs than it holds.
        assert_eq!(
            FxPreset::parse(&bank(b"FxBk", 1, 3, &bytes)),
            Err(Error::Truncated)
        );
    }

    #[test]
    fn vstw_header_is_what_juce_reads() {
        let w = vstw_wrap(b"CcnK");
        assert_eq!(&w[..4], b"VstW");
        // JUCE: header length = field at +4, plus 8; version at +8 is 1.
        let header = u32::from_be_bytes(w[4..8].try_into().unwrap()) as usize + 8;
        assert_eq!(u32::from_be_bytes(w[8..12].try_into().unwrap()), 1);
        assert_eq!(&w[header..], b"CcnK");
    }

    #[test]
    fn mutational_fuzz_never_panics() {
        let p = FxProgram {
            name: "One".into(),
            data: FxData::Params(vec![0.25, 0.5]),
        };
        let body = FxPreset::program_bytes(ID, 3, &p);
        let valid = [body.clone(), bank(b"FxBk", 2, 1, &body)];
        let iters = if cfg!(miri) { 40 } else { 50_000 };
        let mut rng: u64 = 0x9E3779B97F4A7C15;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for n in 0..iters {
            let mut mutant = valid[n % 2].clone();
            for _ in 0..=(next() % 4) {
                let i = (next() as usize) % mutant.len();
                mutant[i] = (next() & 0xff) as u8;
            }
            if next() % 4 == 0 {
                mutant.truncate((next() as usize) % (mutant.len() + 1));
            }
            let _ = FxPreset::parse(&mutant);
        }
    }
}
