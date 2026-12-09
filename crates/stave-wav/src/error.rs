//! What can be wrong with a WAV, read or written.

use std::fmt;
use std::io;

/// Why a WAV was not read or not written.
#[derive(Debug)]
pub enum Error {
    /// The reader or writer failed.
    Io(io::Error),
    /// Not a RIFF file of form WAVE.
    NotWav,
    /// No `fmt ` chunk of at least 16 bytes.
    NoFormat,
    NoData,
    NoChannels,
    /// A format tag and bit depth no [`Sample`](crate::Sample) holds.
    Unsupported {
        tag: u16,
        bits: u16,
    },
    /// More channels than the header's 16-bit count.
    TooManyChannels {
        channels: usize,
    },
    MismatchedChannelLengths {
        lengths: Vec<usize>,
    },
    /// More samples than the header's 32-bit sizes count.
    TooLong,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => e.fmt(f),
            Error::NotWav => f.write_str("not a WAV file"),
            Error::NoFormat => f.write_str("no format chunk"),
            Error::NoData => f.write_str("no data chunk"),
            Error::NoChannels => f.write_str("no channels"),
            Error::Unsupported { tag, bits } => {
                write!(f, "unsupported WAV sample format (tag {tag}, {bits} bits)")
            }
            Error::TooManyChannels { channels } => {
                write!(f, "{channels} channels do not fit a WAV header")
            }
            Error::MismatchedChannelLengths { lengths } => {
                write!(f, "channels have different lengths {lengths:?}")
            }
            Error::TooLong => f.write_str("too long for a WAV file (4 GB)"),
        }
    }
}

// `Io` shows its cause as its own message, so it names no further source.
impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
