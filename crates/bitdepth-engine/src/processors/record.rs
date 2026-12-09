//! Recording to disk: a tap that copies a track's input into a lock-free ring
//! (counting anything it had to drop), and the disk thread that drains
//! every armed track's ring into its own 32-bit float WAV.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::ring::{Consumer, Producer};
use crate::{ProcessContext, Processor};

/// What every tap of one take reports.
#[derive(Default)]
pub struct RecordStats {
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
}

/// Pushes its inputs, interleaved, into the take's ring while the
/// transport runs, and passes them through.
pub struct RecordTap {
    ring: Producer<f32>,
    stats: Arc<RecordStats>,
}

impl RecordTap {
    pub fn new(ring: Producer<f32>, stats: Arc<RecordStats>) -> Self {
        RecordTap { ring, stats }
    }
}

impl Processor for RecordTap {
    fn prepare(&mut self, _sample_rate: f64, _max_block: usize) {}

    fn tail(&self) -> Option<u32> {
        // Never idle-skipped: silence is part of the take.
        None
    }

    fn process(&mut self, cx: &mut ProcessContext) {
        let n = cx.frames;
        if cx.inputs.is_empty() {
            for out in cx.outputs.iter_mut() {
                out[..n].fill(0.0);
            }
            return;
        }
        if cx.transport.playing {
            let dropped = self.ring.push_interleaved(cx.inputs, n);
            self.stats.frames.fetch_add(n as u64, Relaxed);
            if dropped > 0 {
                self.stats.dropped.fetch_add(dropped, Relaxed);
            }
        }
        for (c, out) in cx.outputs.iter_mut().enumerate() {
            out[..n].copy_from_slice(&cx.inputs[c.min(cx.inputs.len() - 1)][..n]);
        }
    }
}

/// One file of a take: where it goes, its width and the ring feeding it.
pub struct TakeFile {
    pub path: PathBuf,
    pub channels: u16,
    pub ring: Consumer<f32>,
}

/// Each written file with its length in frames.
pub type Written = Vec<(PathBuf, u64)>;

/// The disk thread of one take.
pub struct DiskWriter {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<std::io::Result<Written>>>,
}

impl DiskWriter {
    pub fn start(files: Vec<TakeFile>, sample_rate: u32) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("bitdepth-disk".into())
            .spawn(move || -> std::io::Result<Written> {
                let mut open = Vec::with_capacity(files.len());
                for f in files {
                    let mut w = BufWriter::with_capacity(1 << 16, File::create(&f.path)?);
                    w.write_all(&header(sample_rate, f.channels, 0)?)?;
                    open.push((f, w, 0u64));
                }
                let mut chunk: Vec<u8> = Vec::with_capacity(1 << 16);
                loop {
                    let last = flag.load(Relaxed);
                    for (f, w, samples) in open.iter_mut() {
                        chunk.clear();
                        while let Some(x) = f.ring.pop() {
                            chunk.extend_from_slice(&x.to_le_bytes());
                        }
                        *samples += (chunk.len() / 4) as u64;
                        w.write_all(&chunk)?;
                    }
                    if last {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                let mut written = Vec::with_capacity(open.len());
                for (f, w, samples) in open {
                    let frames = samples / u64::from(f.channels.max(1));
                    let mut file = w.into_inner().map_err(|e| e.into_error())?;
                    file.seek(SeekFrom::Start(0))?;
                    file.write_all(&header(sample_rate, f.channels, frames)?)?;
                    written.push((f.path, frames));
                }
                Ok(written)
            })?;
        Ok(DiskWriter {
            stop,
            thread: Some(thread),
        })
    }

    /// Drain what is left, finish every file's header and return each
    /// file with its length in frames.
    pub fn finish(mut self) -> Result<Written, String> {
        self.stop.store(true, Relaxed);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(r)) => r.map_err(|e| format!("could not write the take: {e}")),
            _ => Err("the disk writer stopped unexpectedly".into()),
        }
    }
}

/// The header of a 32-bit float WAV of `frames` frames of `channels`
/// channels. A take too long for a header's sizes (4 GB) is left with
/// its length open: a reader takes the file's own.
fn header(rate: u32, channels: u16, frames: u64) -> std::io::Result<[u8; stave_wav::HEADER]> {
    let format = stave_wav::Format {
        rate,
        channels,
        sample: stave_wav::Sample::F32,
    };
    format
        .header(Some(frames))
        .or_else(|_| format.header(None))
        .map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A take's file is a float WAV of the frames pushed: its header is
    /// finished when the take is, and the samples are the ring's.
    #[test]
    fn a_take_is_a_float_wav_of_what_was_pushed() {
        let dir = std::env::temp_dir().join(format!("bitdepth-take-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("take.wav");
        let (mut tx, rx) = crate::ring::ring::<f32>(64);
        let (left, right) = ([0.5f32, -1.5, 0.25], [-0.5f32, 1.0e-3, 2.0]);
        assert_eq!(tx.push_interleaved(&[&left, &right], 3), 0);
        let files = vec![TakeFile {
            path: path.clone(),
            channels: 2,
            ring: rx,
        }];
        let written = DiskWriter::start(files, 44_100).unwrap().finish().unwrap();
        assert_eq!(written, [(path.clone(), 3)]);
        let file = std::fs::read(&path).unwrap();
        let format = stave_wav::Format {
            rate: 44_100,
            channels: 2,
            sample: stave_wav::Sample::F32,
        };
        assert_eq!(file[..stave_wav::HEADER], format.header(Some(3)).unwrap());
        let audio = stave_wav::read(&mut std::io::Cursor::new(file)).unwrap();
        assert_eq!(audio.channels, [left, right]);
        assert_eq!(header(48_000, 2, 1 << 40).unwrap()[40..], [0xFF; 4]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
