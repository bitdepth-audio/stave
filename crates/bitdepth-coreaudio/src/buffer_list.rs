//! Parsing `kAudioDevicePropertyStreamConfiguration`, which returns a
//! variable-length `AudioBufferList` as raw bytes.
//!
//! LP64 layout: `u32 mNumberBuffers`, 4 bytes padding, then
//! `mNumberBuffers` x `AudioBuffer { u32 channels; u32 bytes; void *data }`
//! (16 bytes each). Parsed from bytes rather than cast so a short or
//! garbled reply is an error, not an out-of-bounds read.

const HEADER: usize = 8;
const BUFFER: usize = 16;

/// Channel count of each buffer (= each stream) in the list, or `None`
/// if `bytes` is shorter than the count it declares.
pub fn channels_per_buffer(bytes: &[u8]) -> Option<Vec<u32>> {
    let count = u32::from_ne_bytes(bytes.get(0..4)?.try_into().ok()?) as usize;
    let end = HEADER.checked_add(count.checked_mul(BUFFER)?)?;
    if bytes.len() < end {
        return None;
    }
    Some(
        (0..count)
            .map(|i| {
                let at = HEADER + i * BUFFER;
                u32::from_ne_bytes(bytes[at..at + 4].try_into().expect("4-byte slice"))
            })
            .collect(),
    )
}

/// Total channels across every buffer.
pub fn total_channels(bytes: &[u8]) -> Option<u32> {
    channels_per_buffer(bytes).map(|c| c.iter().sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(channels: &[u32]) -> Vec<u8> {
        let mut b = vec![0u8; HEADER + channels.len() * BUFFER];
        b[0..4].copy_from_slice(&(channels.len() as u32).to_ne_bytes());
        for (i, c) in channels.iter().enumerate() {
            let at = HEADER + i * BUFFER;
            b[at..at + 4].copy_from_slice(&c.to_ne_bytes());
            b[at + 4..at + 8].copy_from_slice(&(c * 512 * 4).to_ne_bytes());
        }
        b
    }

    #[test]
    fn parses_streams() {
        assert_eq!(channels_per_buffer(&list(&[2, 1, 8])), Some(vec![2, 1, 8]));
        assert_eq!(total_channels(&list(&[2, 1, 8])), Some(11));
        assert_eq!(total_channels(&list(&[])), Some(0));
    }

    #[test]
    fn rejects_truncated() {
        let b = list(&[2, 2]);
        assert_eq!(channels_per_buffer(&b[..b.len() - 1]), None);
        assert_eq!(channels_per_buffer(&[1, 0]), None);
        let mut huge = list(&[]);
        huge[0..4].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert_eq!(channels_per_buffer(&huge), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layout_matches_ffi_struct() {
        use crate::mac::ffi::hal::{AudioBuffer, AudioBufferList};
        assert_eq!(std::mem::size_of::<AudioBuffer>(), BUFFER);
        assert_eq!(std::mem::offset_of!(AudioBufferList, mBuffers), HEADER);
    }
}
