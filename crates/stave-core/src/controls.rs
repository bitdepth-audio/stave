//! A plugin's suggested controller pages and macro ranges.
//!
//! Descriptions are read while opening a plugin. They are never consulted
//! by the audio thread.

use crate::params::{ParamId, Params};

/// A semantic parameter role used by controller profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Role {
    Cutoff = 0,
    Resonance = 1,
    Attack = 2,
    Decay = 3,
    Sustain = 4,
    Release = 5,
    Drive = 6,
    Mix = 7,
    Gain = 8,
    Pan = 9,
    Rate = 10,
    Depth = 11,
    Time = 12,
    Feedback = 13,
    Tone = 14,
    Size = 15,
}

/// One named bank of eight controller slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlPage {
    pub name: String,
    pub slots: [Option<ParamId>; 8],
}

/// A named macro mapped linearly to a range of normalized parameter values.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlMacro {
    pub name: String,
    pub targets: Vec<(ParamId, f32, f32)>,
}

/// Controller-facing suggestions declared by a plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Controls {
    pub pages: Vec<ControlPage>,
    pub macros: Vec<ControlMacro>,
    /// Semantic roles attached to parameters, copied from their metadata.
    pub roles: Vec<(ParamId, Role)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlsError {
    EmptyPageName(usize),
    EmptyMacroName(usize),
    UnknownParam(ParamId),
    UncontrollableParam(ParamId),
    DuplicateSlot(ParamId),
    InvalidRange(ParamId),
    EmptyMacro(usize),
}

/// A malformed or unsupported controller description on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlsWireError {
    Truncated,
    UnsupportedVersion(u8),
    InvalidUtf8,
    TooLarge,
    TrailingBytes,
    InvalidRole,
}

const WIRE_MAGIC: &[u8; 4] = b"STVC";
const WIRE_VERSION: u8 = 1;

/// Encode a versioned controller description. Calls are intended for plugin
/// open and host inspection, never for the audio thread.
pub fn encode(controls: &Controls) -> Result<Vec<u8>, ControlsWireError> {
    fn count(out: &mut Vec<u8>, n: usize) -> Result<(), ControlsWireError> {
        out.extend_from_slice(
            &u16::try_from(n)
                .map_err(|_| ControlsWireError::TooLarge)?
                .to_le_bytes(),
        );
        Ok(())
    }
    fn string(out: &mut Vec<u8>, s: &str) -> Result<(), ControlsWireError> {
        count(out, s.len())?;
        out.extend_from_slice(s.as_bytes());
        Ok(())
    }
    let mut out = Vec::new();
    out.extend_from_slice(WIRE_MAGIC);
    out.push(WIRE_VERSION);
    count(&mut out, controls.pages.len())?;
    for page in &controls.pages {
        string(&mut out, &page.name)?;
        for id in page.slots {
            match id {
                Some(id) => {
                    out.push(1);
                    out.extend_from_slice(&id.0.to_le_bytes());
                }
                None => out.push(0),
            }
        }
    }
    count(&mut out, controls.macros.len())?;
    for mac in &controls.macros {
        string(&mut out, &mac.name)?;
        count(&mut out, mac.targets.len())?;
        for (id, lo, hi) in &mac.targets {
            out.extend_from_slice(&id.0.to_le_bytes());
            out.extend_from_slice(&lo.to_bits().to_le_bytes());
            out.extend_from_slice(&hi.to_bits().to_le_bytes());
        }
    }
    count(&mut out, controls.roles.len())?;
    for (id, role) in &controls.roles {
        out.extend_from_slice(&id.0.to_le_bytes());
        out.push(*role as u8);
    }
    Ok(out)
}

/// Decode the exact versioned representation emitted by [`encode`].
pub fn decode(bytes: &[u8]) -> Result<Controls, ControlsWireError> {
    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }
    impl Reader<'_> {
        fn take<const N: usize>(&mut self) -> Result<[u8; N], ControlsWireError> {
            let end = self.at.checked_add(N).ok_or(ControlsWireError::Truncated)?;
            let value = self
                .bytes
                .get(self.at..end)
                .ok_or(ControlsWireError::Truncated)?;
            self.at = end;
            Ok(value.try_into().expect("fixed length"))
        }
        fn count(&mut self) -> Result<usize, ControlsWireError> {
            Ok(u16::from_le_bytes(self.take()?) as usize)
        }
        fn string(&mut self) -> Result<String, ControlsWireError> {
            let n = self.count()?;
            let end = self.at.checked_add(n).ok_or(ControlsWireError::Truncated)?;
            let text = std::str::from_utf8(
                self.bytes
                    .get(self.at..end)
                    .ok_or(ControlsWireError::Truncated)?,
            )
            .map_err(|_| ControlsWireError::InvalidUtf8)?;
            self.at = end;
            Ok(text.to_owned())
        }
    }
    let mut r = Reader { bytes, at: 0 };
    if &r.take::<4>()? != WIRE_MAGIC {
        return Err(ControlsWireError::UnsupportedVersion(0));
    }
    let version = r.take::<1>()?[0];
    if version != WIRE_VERSION {
        return Err(ControlsWireError::UnsupportedVersion(version));
    }
    let page_count = r.count()?;
    let mut pages = Vec::with_capacity(page_count);
    for _ in 0..page_count {
        let name = r.string()?;
        let mut slots = [None; 8];
        for slot in &mut slots {
            match r.take::<1>()?[0] {
                0 => {}
                1 => *slot = Some(ParamId(u32::from_le_bytes(r.take()?))),
                _ => return Err(ControlsWireError::Truncated),
            }
        }
        pages.push(ControlPage { name, slots });
    }
    let macro_count = r.count()?;
    let mut macros = Vec::with_capacity(macro_count);
    for _ in 0..macro_count {
        let name = r.string()?;
        let target_count = r.count()?;
        let mut targets = Vec::with_capacity(target_count);
        for _ in 0..target_count {
            let id = ParamId(u32::from_le_bytes(r.take()?));
            let lo = f32::from_bits(u32::from_le_bytes(r.take()?));
            let hi = f32::from_bits(u32::from_le_bytes(r.take()?));
            targets.push((id, lo, hi));
        }
        macros.push(ControlMacro { name, targets });
    }
    let role_count = r.count()?;
    let mut roles = Vec::with_capacity(role_count);
    for _ in 0..role_count {
        let id = ParamId(u32::from_le_bytes(r.take()?));
        let role = match r.take::<1>()?[0] {
            0 => Role::Cutoff,
            1 => Role::Resonance,
            2 => Role::Attack,
            3 => Role::Decay,
            4 => Role::Sustain,
            5 => Role::Release,
            6 => Role::Drive,
            7 => Role::Mix,
            8 => Role::Gain,
            9 => Role::Pan,
            10 => Role::Rate,
            11 => Role::Depth,
            12 => Role::Time,
            13 => Role::Feedback,
            14 => Role::Tone,
            15 => Role::Size,
            _ => return Err(ControlsWireError::InvalidRole),
        };
        roles.push((id, role));
    }
    if r.at != bytes.len() {
        return Err(ControlsWireError::TrailingBytes);
    }
    Ok(Controls {
        pages,
        macros,
        roles,
    })
}

impl Controls {
    /// Build a complete, stable default declaration from the parameter table.
    /// Plugins should prefer hand-tuned pages and macro ranges when the
    /// controls have a meaningful layout; this helper is useful for plugins
    /// whose metadata already supplies the intended order and groups.
    pub fn from_params(params: &dyn Params) -> Self {
        let mut groups: Vec<(String, Vec<ParamId>)> = Vec::new();
        let mut roles = Vec::new();
        let mut macro_ids = Vec::new();
        for index in 0..params.count() {
            let Some(param) = params.by_index(index) else {
                continue;
            };
            let meta = param.meta();
            if meta.flags.non_automatable || meta.flags.bypass {
                continue;
            }
            let group = if meta.group.is_empty() {
                "Main"
            } else {
                meta.group
            };
            if let Some((_, ids)) = groups.iter_mut().find(|(name, _)| name == group) {
                ids.push(meta.id);
            } else {
                groups.push((group.to_owned(), vec![meta.id]));
            }
            if let Some(role) = meta.role {
                roles.push((meta.id, role));
            }
            if macro_ids.len() < 4 {
                macro_ids.push((meta.id, meta.name));
            }
        }
        let mut pages = Vec::new();
        for (group, ids) in groups {
            for (page_index, chunk) in ids.chunks(8).enumerate() {
                let mut slots = [None; 8];
                for (slot, id) in chunk.iter().copied().enumerate() {
                    slots[slot] = Some(id);
                }
                let name = if page_index == 0 {
                    group.to_owned()
                } else {
                    format!("{group} {}", page_index + 1)
                };
                pages.push(ControlPage { name, slots });
            }
        }
        let macros = macro_ids
            .into_iter()
            .map(|(id, name)| ControlMacro {
                name: name.to_owned(),
                targets: vec![(id, 0.0, 1.0)],
            })
            .collect();
        Self {
            pages,
            macros,
            roles,
        }
    }

    /// Validate every reference and range. Invalid declarations are errors;
    /// the host must not silently omit a broken slot.
    pub fn check(&self, params: &dyn Params) -> Result<(), ControlsError> {
        use std::collections::HashSet;
        let mut slots = HashSet::new();
        for (page_index, page) in self.pages.iter().enumerate() {
            if page.name.trim().is_empty() {
                return Err(ControlsError::EmptyPageName(page_index));
            }
            for id in page.slots.iter().flatten() {
                let p = params.by_id(*id).ok_or(ControlsError::UnknownParam(*id))?;
                if p.meta().flags.non_automatable || p.meta().flags.bypass {
                    return Err(ControlsError::UncontrollableParam(*id));
                }
                if !slots.insert(*id) {
                    return Err(ControlsError::DuplicateSlot(*id));
                }
            }
        }
        for (macro_index, mac) in self.macros.iter().enumerate() {
            if mac.name.trim().is_empty() {
                return Err(ControlsError::EmptyMacroName(macro_index));
            }
            if mac.targets.is_empty() {
                return Err(ControlsError::EmptyMacro(macro_index));
            }
            for (id, lo, hi) in &mac.targets {
                let p = params.by_id(*id).ok_or(ControlsError::UnknownParam(*id))?;
                if p.meta().flags.non_automatable || p.meta().flags.bypass {
                    return Err(ControlsError::UncontrollableParam(*id));
                }
                if !lo.is_finite() || !hi.is_finite() || lo < &0.0 || hi > &1.0 || lo > hi {
                    return Err(ControlsError::InvalidRange(*id));
                }
            }
        }
        for (id, _) in &self.roles {
            let p = params.by_id(*id).ok_or(ControlsError::UnknownParam(*id))?;
            if p.meta().flags.non_automatable || p.meta().flags.bypass {
                return Err(ControlsError::UncontrollableParam(*id));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{AnyParam, FloatParam, Range};

    struct Table(FloatParam);
    impl Params for Table {
        fn count(&self) -> usize {
            1
        }
        fn by_index(&self, index: usize) -> Option<&dyn AnyParam> {
            (index == 0).then_some(&self.0 as &dyn AnyParam)
        }
    }

    fn table() -> Table {
        Table(FloatParam::new(
            ParamId(1),
            "Cutoff",
            Range::linear(20.0, 20_000.0),
        ))
    }

    #[test]
    fn validates_page_and_macro_targets() {
        let controls = Controls {
            pages: vec![ControlPage {
                name: "Filter".into(),
                slots: [Some(ParamId(1)), None, None, None, None, None, None, None],
            }],
            macros: vec![ControlMacro {
                name: "Sweep".into(),
                targets: vec![(ParamId(1), 0.1, 0.9)],
            }],
            roles: vec![],
        };
        assert_eq!(controls.check(&table()), Ok(()));
    }

    #[test]
    fn metadata_declaration_uses_groups_roles_and_valid_macro_targets() {
        let params = Table(
            FloatParam::new(ParamId(1), "Cutoff", Range::linear(20.0, 20_000.0))
                .group("Filter")
                .role(Role::Cutoff),
        );
        let controls = Controls::from_params(&params);
        assert_eq!(controls.pages.len(), 1);
        assert_eq!(controls.pages[0].name, "Filter");
        assert_eq!(controls.pages[0].slots[0], Some(ParamId(1)));
        assert_eq!(controls.roles, vec![(ParamId(1), Role::Cutoff)]);
        assert_eq!(controls.check(&params), Ok(()));
    }

    #[test]
    fn parameter_roles_are_stable_semantic_tags() {
        let param =
            FloatParam::new(ParamId(1), "Cutoff", Range::linear(20.0, 20_000.0)).role(Role::Cutoff);
        assert_eq!(param.meta().role, Some(Role::Cutoff));
    }

    #[test]
    fn wire_round_trip_and_rejects_trailing_or_unknown_versions() {
        let controls = Controls {
            pages: vec![ControlPage {
                name: "Filter".into(),
                slots: [Some(ParamId(1)), None, None, None, None, None, None, None],
            }],
            macros: vec![ControlMacro {
                name: "Sweep".into(),
                targets: vec![(ParamId(1), 0.1, 0.9)],
            }],
            roles: vec![(ParamId(1), Role::Cutoff)],
        };
        let bytes = encode(&controls).unwrap();
        assert_eq!(decode(&bytes).unwrap(), controls);
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(decode(&trailing), Err(ControlsWireError::TrailingBytes));
        let mut future = bytes;
        future[4] = 2;
        assert_eq!(
            decode(&future),
            Err(ControlsWireError::UnsupportedVersion(2))
        );
    }

    /// Seeded xorshift: the same cases every run, no dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> usize {
            (self.next() % n) as usize
        }
        fn name(&mut self) -> String {
            let alphabet = ["a", "Z", " ", "é", "→", "7", "Filter"];
            (0..self.below(6))
                .map(|_| alphabet[self.below(alphabet.len() as u64)])
                .collect()
        }
    }

    fn random_controls(rng: &mut Rng) -> Controls {
        let pages = (0..rng.below(4))
            .map(|_| {
                let mut slots = [None; 8];
                for slot in &mut slots {
                    if rng.below(2) == 0 {
                        *slot = Some(ParamId(rng.next() as u32));
                    }
                }
                ControlPage {
                    name: rng.name(),
                    slots,
                }
            })
            .collect();
        let macros = (0..rng.below(5))
            .map(|_| ControlMacro {
                name: rng.name(),
                targets: (0..rng.below(4))
                    .map(|_| {
                        let lo = rng.below(1001) as f32 / 1000.0;
                        let hi = rng.below(1001) as f32 / 1000.0;
                        (ParamId(rng.next() as u32), lo, hi)
                    })
                    .collect(),
            })
            .collect();
        let roles = (0..rng.below(5))
            .map(|_| {
                let role = decode_role_for_test(rng.below(16) as u8);
                (ParamId(rng.next() as u32), role)
            })
            .collect();
        Controls {
            pages,
            macros,
            roles,
        }
    }

    /// A role from its wire byte, through `decode` itself.
    fn decode_role_for_test(byte: u8) -> Role {
        let mut bytes = encode(&Controls::default()).unwrap();
        bytes.truncate(bytes.len() - 2);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(byte);
        decode(&bytes).unwrap().roles[0].1
    }

    #[test]
    fn random_declarations_round_trip_and_every_truncation_fails() {
        let mut rng = Rng(0x5eed_c0de_2026_1229);
        for _ in 0..500 {
            let controls = random_controls(&mut rng);
            let bytes = encode(&controls).unwrap();
            assert_eq!(decode(&bytes).as_ref(), Ok(&controls));
            for end in 0..bytes.len() {
                assert!(
                    decode(&bytes[..end]).is_err(),
                    "a {end}-byte prefix of {controls:?} decoded"
                );
            }
        }
    }

    #[test]
    fn every_role_byte_round_trips_and_unknown_ones_fail() {
        for byte in 0..16u8 {
            assert_eq!(decode_role_for_test(byte) as u8, byte);
        }
        let mut bytes = encode(&Controls {
            roles: vec![(ParamId(1), Role::Size)],
            ..Controls::default()
        })
        .unwrap();
        for byte in 16..=u8::MAX {
            *bytes.last_mut().unwrap() = byte;
            assert_eq!(decode(&bytes), Err(ControlsWireError::InvalidRole));
        }
    }

    #[test]
    fn rejects_unknown_ids_duplicate_slots_and_invalid_ranges() {
        let mut controls = Controls {
            pages: vec![ControlPage {
                name: "Filter".into(),
                slots: [
                    Some(ParamId(1)),
                    Some(ParamId(1)),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                ],
            }],
            macros: vec![],
            roles: vec![],
        };
        assert_eq!(
            controls.check(&table()),
            Err(ControlsError::DuplicateSlot(ParamId(1)))
        );
        controls.pages[0].slots[1] = None;
        controls.macros.push(ControlMacro {
            name: "Bad".into(),
            targets: vec![(ParamId(2), 0.0, 1.0)],
        });
        assert_eq!(
            controls.check(&table()),
            Err(ControlsError::UnknownParam(ParamId(2)))
        );
        controls.macros[0].targets[0] = (ParamId(1), 0.8, 0.2);
        assert_eq!(
            controls.check(&table()),
            Err(ControlsError::InvalidRange(ParamId(1)))
        );
    }
}
