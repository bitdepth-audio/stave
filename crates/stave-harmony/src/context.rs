//! The harmony in force at one moment, as a host hands it to a plugin.

use crate::chord::Symbol;
use crate::key::{Key, Mode};
use crate::pitch::{PitchClass, PitchSet};

/// The song's key and chord at one point, in eight bytes: `Copy`, no
/// allocation, the same layout on every target. A plugin reads it in its
/// audio callback; [`to_bytes`](Self::to_bytes) is its wire form.
///
/// - `key`: the tonic's pitch class in bits 0–3, the [`Mode`] in bits
///   4–7; bit 15 set means no key.
/// - `chord`: the root's pitch class in bits 0–3, the bass's in bits 4–7
///   (15 for root position); bit 15 set means no chord (N.C.).
/// - `scale`: the key's pitch classes (empty with no key).
/// - `chord_tones`: the chord's pitch classes (empty with no chord).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct HarmonyContext {
    key: u16,
    chord: u16,
    scale: PitchSet,
    chord_tones: PitchSet,
}

const _: [(); 8] = [(); core::mem::size_of::<HarmonyContext>()];

const NONE: u16 = 1 << 15;
const ROOT_POSITION: u16 = 0xf;

impl Default for HarmonyContext {
    fn default() -> Self {
        Self::NONE
    }
}

impl HarmonyContext {
    /// The CLAP event space a host carries the context in, named through
    /// `clap.event-registry`: each block holds one event of
    /// [`CLAP_EVENT_TYPE`](Self::CLAP_EVENT_TYPE) at frame 0, the event
    /// header followed by [`to_bytes`](Self::to_bytes). A plugin that never
    /// asks for the space skips it, as CLAP requires of unknown spaces.
    pub const CLAP_EVENT_SPACE: &'static core::ffi::CStr = c"com.bitdepth.harmony/1";

    /// The event's type within [`CLAP_EVENT_SPACE`](Self::CLAP_EVENT_SPACE).
    pub const CLAP_EVENT_TYPE: u16 = 0;

    /// No key and no chord.
    pub const NONE: Self = Self {
        key: NONE,
        chord: NONE,
        scale: PitchSet::EMPTY,
        chord_tones: PitchSet::EMPTY,
    };

    pub fn new(key: Option<Key>, chord: Option<&Symbol>) -> Self {
        let (key_bits, scale) = match key {
            Some(k) => (
                u16::from(k.tonic.pitch().value()) | u16::from(k.mode.index()) << 4,
                k.scale(),
            ),
            None => (NONE, PitchSet::EMPTY),
        };
        let (chord_bits, chord_tones) = match chord {
            Some(c) => {
                let bass = c
                    .bass
                    .map_or(ROOT_POSITION, |b| u16::from(b.pitch().value()));
                (u16::from(c.root.pitch().value()) | bass << 4, c.tones())
            }
            None => (NONE, PitchSet::EMPTY),
        };
        Self {
            key: key_bits,
            chord: chord_bits,
            scale,
            chord_tones,
        }
    }

    /// The key's tonic and mode.
    pub fn key(&self) -> Option<(PitchClass, Mode)> {
        if self.key & NONE != 0 {
            return None;
        }
        Some((
            PitchClass::new((self.key & 0xf) as u8)?,
            Mode::from_index((self.key >> 4 & 0xf) as u8)?,
        ))
    }

    /// The chord's root.
    pub fn root(&self) -> Option<PitchClass> {
        if self.chord & NONE != 0 {
            return None;
        }
        PitchClass::new((self.chord & 0xf) as u8)
    }

    /// The chord's bass: the slash bass, else the root.
    pub fn bass(&self) -> Option<PitchClass> {
        let root = self.root()?;
        match self.chord >> 4 & 0xf {
            ROOT_POSITION => Some(root),
            b => PitchClass::new(b as u8),
        }
    }

    pub fn scale(&self) -> PitchSet {
        self.scale
    }

    pub fn chord_tones(&self) -> PitchSet {
        self.chord_tones
    }

    /// The wire form: the four fields little-endian, in order.
    pub fn to_bytes(&self) -> [u8; 8] {
        let mut b = [0; 8];
        for (i, v) in [
            self.key,
            self.chord,
            self.scale.bits(),
            self.chord_tones.bits(),
        ]
        .into_iter()
        .enumerate()
        {
            b[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// From the wire form; `None` for bytes no [`HarmonyContext`] writes.
    pub fn from_bytes(b: [u8; 8]) -> Option<Self> {
        let word = |i: usize| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
        let (key, chord) = (word(0), word(1));
        let c = Self {
            key,
            chord,
            scale: PitchSet::from_bits(word(2))?,
            chord_tones: PitchSet::from_bits(word(3))?,
        };
        let key_ok = if key & NONE != 0 {
            key == NONE && c.scale.is_empty()
        } else {
            key >> 8 == 0 && c.key().is_some()
        };
        let chord_ok = if chord & NONE != 0 {
            chord == NONE && c.chord_tones.is_empty()
        } else {
            chord >> 8 == 0 && c.root().is_some() && c.bass().is_some()
        };
        (key_ok && chord_ok).then_some(c)
    }
}
