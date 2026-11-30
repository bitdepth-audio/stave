//! IO (virtual) format negotiation: the IOProc only speaks 32-bit float
//! linear PCM, interleaved or not.

use super::devices::streams;
use super::ffi::hal::*;
use super::property::{get, global, set};
use crate::device_info::DeviceId;
use crate::error::{Error, Result};

pub(crate) fn is_float32(f: &AudioStreamBasicDescription) -> bool {
    f.mFormatID == kAudioFormatLinearPCM
        && f.mFormatFlags & kAudioFormatFlagIsFloat != 0
        && f.mBitsPerChannel == 32
}

/// The same stream as packed float32, keeping rate, channels and
/// interleaving.
pub(crate) fn as_float32(f: &AudioStreamBasicDescription) -> AudioStreamBasicDescription {
    let non_interleaved = f.mFormatFlags & kAudioFormatFlagIsNonInterleaved;
    let bytes_per_frame = if non_interleaved != 0 {
        4
    } else {
        4 * f.mChannelsPerFrame
    };
    AudioStreamBasicDescription {
        mSampleRate: f.mSampleRate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked | non_interleaved,
        mBytesPerPacket: bytes_per_frame,
        mFramesPerPacket: 1,
        mBytesPerFrame: bytes_per_frame,
        mChannelsPerFrame: f.mChannelsPerFrame,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

pub(crate) fn describe(f: &AudioStreamBasicDescription) -> String {
    format!(
        "{} {}-bit flags {:#x}, {} ch @ {} Hz",
        crate::fourcc::describe(f.mFormatID as i32),
        f.mBitsPerChannel,
        f.mFormatFlags,
        f.mChannelsPerFrame,
        f.mSampleRate
    )
}

/// Makes every stream in one direction deliver float32, or says which
/// format it is stuck at.
pub(crate) fn ensure_float32(device: DeviceId, input: bool) -> Result<()> {
    let addr = global(kAudioStreamPropertyVirtualFormat);
    for stream in streams(device, input)? {
        let fmt: AudioStreamBasicDescription =
            get(stream, addr, "kAudioStreamPropertyVirtualFormat")?;
        if is_float32(&fmt) {
            continue;
        }
        let want = as_float32(&fmt);
        let _ = set(stream, addr, &want, "set kAudioStreamPropertyVirtualFormat");
        let now: AudioStreamBasicDescription =
            get(stream, addr, "kAudioStreamPropertyVirtualFormat")?;
        if !is_float32(&now) {
            return Err(Error::UnsupportedFormat {
                device,
                input,
                found: describe(&now),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int16_stereo() -> AudioStreamBasicDescription {
        AudioStreamBasicDescription {
            mSampleRate: 48000.0,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: 0x4 | kAudioFormatFlagIsPacked, // signed int
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 16,
            mReserved: 0,
        }
    }

    #[test]
    fn converts_to_float_keeping_layout() {
        let f = as_float32(&int16_stereo());
        assert!(is_float32(&f));
        assert_eq!((f.mBytesPerFrame, f.mChannelsPerFrame), (8, 2));

        let mut planar = int16_stereo();
        planar.mFormatFlags |= kAudioFormatFlagIsNonInterleaved;
        let f = as_float32(&planar);
        assert_eq!(f.mBytesPerFrame, 4);
        assert_ne!(f.mFormatFlags & kAudioFormatFlagIsNonInterleaved, 0);
    }

    #[test]
    fn rejects_int_and_describes() {
        assert!(!is_float32(&int16_stereo()));
        assert_eq!(
            describe(&int16_stereo()),
            "'lpcm' (1819304813) 16-bit flags 0xc, 2 ch @ 48000 Hz"
        );
    }
}
