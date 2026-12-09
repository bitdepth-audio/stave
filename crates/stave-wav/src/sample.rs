//! How one sample is stored, and the one conversion between it and f32.

/// How a WAV stores a sample: little-endian, integers signed except the
/// one-byte kind.
///
/// **The scale.** An integer code `c` of `n` bits is the sample
/// `c / 2^(n−1)`, so full scale is `[−1, 1)`. Writing rounds
/// `x · 2^(n−1)` to the nearest code (halves away from zero) and clips it
/// to `[−2^(n−1), 2^(n−1) − 1]`: every code read and written again is the
/// same code, and +1.0 clips to the top code, one step under it. Float
/// samples are stored as they are, beyond full scale too (64-bit ones
/// rounded to f32 on reading).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// Unsigned 8-bit, 128 at rest.
    U8,
    I16,
    I24,
    I32,
    F32,
    F64,
}

/// `x` as the nearest code of `bits` bits, clipped to their range.
#[inline]
fn code(x: f32, bits: u32) -> i32 {
    let full = (1i64 << (bits - 1)) as f64;
    // NaN casts to 0.
    (f64::from(x) * full).round().clamp(-full, full - 1.0) as i32
}

impl Sample {
    /// Every kind.
    pub const ALL: [Sample; 6] = [
        Sample::U8,
        Sample::I16,
        Sample::I24,
        Sample::I32,
        Sample::F32,
        Sample::F64,
    ];

    /// Bytes a sample.
    pub const fn bytes(self) -> usize {
        match self {
            Sample::U8 => 1,
            Sample::I16 => 2,
            Sample::I24 => 3,
            Sample::I32 | Sample::F32 => 4,
            Sample::F64 => 8,
        }
    }

    /// The header's format tag: 1 integer PCM, 3 IEEE float.
    pub const fn tag(self) -> u16 {
        match self {
            Sample::F32 | Sample::F64 => 3,
            _ => 1,
        }
    }

    /// The sample `b` opens with ([`bytes`](Self::bytes) of it are read).
    #[inline]
    pub fn get(self, b: &[u8]) -> f32 {
        match self {
            Sample::U8 => (i32::from(b[0]) - 128) as f32 * (1.0 / 128.0),
            Sample::I16 => f32::from(i16::from_le_bytes([b[0], b[1]])) * (1.0 / 32_768.0),
            Sample::I24 => {
                (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 * (1.0 / 8_388_608.0)
            }
            Sample::I32 => {
                i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 * (1.0 / 2_147_483_648.0)
            }
            Sample::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Sample::F64 => {
                f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32
            }
        }
    }

    /// Append `x` to `out`.
    #[inline]
    pub fn put(self, x: f32, out: &mut Vec<u8>) {
        match self {
            Sample::U8 => out.push((code(x, 8) + 128) as u8),
            Sample::I16 => out.extend_from_slice(&code(x, 16).to_le_bytes()[..2]),
            Sample::I24 => out.extend_from_slice(&code(x, 24).to_le_bytes()[..3]),
            Sample::I32 => out.extend_from_slice(&code(x, 32).to_le_bytes()),
            Sample::F32 => out.extend_from_slice(&x.to_le_bytes()),
            Sample::F64 => out.extend_from_slice(&f64::from(x).to_le_bytes()),
        }
    }

    /// Append every sample of `samples` (a file's are interleaved: frame
    /// by frame, channel by channel) to `out`.
    pub fn encode(self, samples: impl IntoIterator<Item = f32>, out: &mut Vec<u8>) {
        // The kind is matched once, not once a sample.
        #[inline]
        fn each(samples: impl IntoIterator<Item = f32>, mut put: impl FnMut(f32)) {
            for x in samples {
                put(x);
            }
        }
        match self {
            Sample::U8 => each(samples, |x| Sample::U8.put(x, out)),
            Sample::I16 => each(samples, |x| Sample::I16.put(x, out)),
            Sample::I24 => each(samples, |x| Sample::I24.put(x, out)),
            Sample::I32 => each(samples, |x| Sample::I32.put(x, out)),
            Sample::F32 => each(samples, |x| Sample::F32.put(x, out)),
            Sample::F64 => each(samples, |x| Sample::F64.put(x, out)),
        }
    }

    /// Decode the frames `raw` holds, of `channels` samples each, into
    /// `out`, one slice a channel (the first of them where `out` has
    /// fewer): each sample opens a slot of `width` bytes (its own
    /// [`bytes`](Self::bytes) when packed, more in a wider frame). As
    /// many frames as both hold are decoded.
    pub fn decode(self, raw: &[u8], channels: usize, width: usize, out: &mut [&mut [f32]]) {
        #[inline]
        fn each(
            raw: &[u8],
            frame: usize,
            width: usize,
            out: &mut [&mut [f32]],
            get: impl Fn(&[u8]) -> f32,
        ) {
            let frames = out.iter().map(|o| o.len()).min().unwrap_or(0);
            for (i, frame) in raw.chunks_exact(frame).take(frames).enumerate() {
                for (c, o) in out.iter_mut().enumerate() {
                    o[i] = get(&frame[c * width..]);
                }
            }
        }
        if channels == 0 || width < self.bytes() {
            return;
        }
        let frame = channels * width;
        let held = out.len().min(channels);
        let out = &mut out[..held];
        match self {
            Sample::U8 => each(raw, frame, width, out, |b| Sample::U8.get(b)),
            Sample::I16 => each(raw, frame, width, out, |b| Sample::I16.get(b)),
            Sample::I24 => each(raw, frame, width, out, |b| Sample::I24.get(b)),
            Sample::I32 => each(raw, frame, width, out, |b| Sample::I32.get(b)),
            Sample::F32 => each(raw, frame, width, out, |b| Sample::F32.get(b)),
            Sample::F64 => each(raw, frame, width, out, |b| Sample::F64.get(b)),
        }
    }
}
