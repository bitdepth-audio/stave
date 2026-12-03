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
        if cx.transport.playing {
            let mut dropped = 0u64;
            for i in 0..n {
                for ch in cx.inputs.iter() {
                    if self.ring.push(ch[i]).is_err() {
                        dropped += 1;
                    }
                }
            }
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
                    w.write_all(&header(sample_rate, f.channels, 0))?;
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
                    file.write_all(&header(sample_rate, f.channels, frames))?;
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

/// An IEEE-float WAV header for `frames` frames of `channels` channels.
fn header(rate: u32, channels: u16, frames: u64) -> [u8; 44] {
    let block = 4 * u32::from(channels);
    let data = (frames * u64::from(block)) as u32;
    let mut h = [0u8; 44];
    let mut put = |at: usize, b: &[u8]| h[at..at + b.len()].copy_from_slice(b);
    put(0, b"RIFF");
    put(4, &(36 + data).to_le_bytes());
    put(8, b"WAVEfmt ");
    put(16, &16u32.to_le_bytes());
    put(20, &3u16.to_le_bytes());
    put(22, &channels.to_le_bytes());
    put(24, &rate.to_le_bytes());
    put(28, &(rate * block).to_le_bytes());
    put(32, &(block as u16).to_le_bytes());
    put(34, &32u16.to_le_bytes());
    put(36, b"data");
    put(40, &data.to_le_bytes());
    h
}
