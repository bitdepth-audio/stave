//! WAV files, the one place they are parsed, converted and written:
//! every reader and writer of the workspace (the host tools, Bloom's
//! streaming media and exports, its recorder, the capture folders) is
//! this code under its own file handling.
//!
//! Pure: it reads and writes through `std::io`'s traits and opens
//! nothing, so it is the same on every target (the browser's too) and a
//! file is as good as a byte slice under a `Cursor`.
//!
//! ```text
//! Sample   how a sample is stored; the one conversion to and from f32,
//!          and its scale
//! Format   rate, channels and sample kind; the header that states them
//! Header   a file's format, length and chunks, parsed; its frames read
//!          in pieces (seeking, into the caller's buffers)
//! read     a whole file as an Audio
//! write    channels as a whole file (shape: whether a file holds them)
//! ```
//!
//! ```
//! use std::io::Cursor;
//! use stave_wav::{Header, Sample};
//!
//! let mut file = Vec::new();
//! stave_wav::write(&mut file, 48_000, Sample::I24, &[[0.0f32, 0.5], [-1.0, 0.25]])?;
//! let mut file = Cursor::new(file);
//! let header = Header::read(&mut file)?;
//! assert_eq!((header.format.channels, header.frames), (2, 2));
//! // The second frame alone, into buffers the caller owns.
//! let (mut left, mut right) = ([0.0], [0.0]);
//! header.read_frames(&mut file, 1, &mut [&mut left, &mut right], &mut Vec::new())?;
//! assert_eq!((left, right), ([0.5], [0.25]));
//! # Ok::<(), stave_wav::Error>(())
//! ```

mod audio;
mod error;
mod format;
mod header;
mod sample;

pub use audio::{read, shape, write, Audio};
pub use error::Error;
pub use format::{Format, HEADER};
pub use header::{Chunk, Header};
pub use sample::Sample;

#[cfg(test)]
mod tests;
