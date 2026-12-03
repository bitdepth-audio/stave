//! Recording to disk: a tap that copies a track's input into a lock-free ring
//! (counting anything it had to drop), and the disk thread that drains
//! every armed track's ring into its own 32-bit float WAV.
//!
//! A take that cannot go on stops at once and says so: a failed write, free
//! space under the caller's floor, or a file at the WAV size limit ends the
//! take on the disk thread, which raises [`DiskWriter::stopped`] and calls
//! the caller's `on_stop` (the audio thread is never involved: its taps keep
//! pushing into rings nobody drains, and count the samples as dropped). Every
//! file is then closed with a header for exactly the whole frames it holds.
//!
//! A take file is readable at any moment: its header is rewritten every
//! [`CHECKPOINT`] for the frames written so far and the file is flushed to
//! the disk every [`SYNC`], so a crash or a kill leaves a valid WAV at most a
//! checkpoint short. [`repair_take`] then sets the header from the file's
//! real length, so even that last stretch is kept. A take too long for a
//! header's 32-bit sizes (4 GB) carries on with its length left open (a
//! reader takes the file's own), so length alone never stops one.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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

/// How often a running take's headers are brought up to date.
pub const CHECKPOINT: Duration = Duration::from_secs(1);
/// How often a running take's files are flushed to the disk itself (on
/// macOS a full flush of the drive's cache, too slow to do every second).
pub const SYNC: Duration = Duration::from_secs(10);
/// The header's length, bytes.
const HEADER: u64 = stave_wav::HEADER as u64;

/// Where a take's samples go: a file, or a test's stand-in for a disk that fails.
pub trait TakeSink: Write + Seek + Send {
    /// Cut the file to `len` bytes.
    fn set_len(&mut self, len: u64) -> io::Result<()>;
    /// Push what was written to the disk.
    fn sync(&mut self) -> io::Result<()>;
}

impl TakeSink for File {
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        File::set_len(self, len)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.sync_data()
    }
}

/// Opens a take file's sink.
pub type TakeOpen = Box<dyn FnMut(&Path) -> io::Result<Box<dyn TakeSink>>>;

/// The free space a running take must keep.
pub struct SpaceGuard {
    /// Bytes free where the take is written; `None` when it cannot be read
    /// (the take carries on: a failed write still stops it).
    pub free: Box<dyn FnMut() -> Option<u64> + Send>,
    /// The take stops when less than this is free.
    pub floor: u64,
}

/// How a take is written (the default: plain files, no space guard).
#[derive(Default)]
pub struct TakeOptions {
    /// Opens each file; `None` creates it on disk.
    pub open: Option<TakeOpen>,
    /// Checked at every header checkpoint (once a second).
    pub space: Option<SpaceGuard>,
    /// Called once, on the disk thread, when the take stops on its own (see
    /// [`TakeStop`]). It must not call [`DiskWriter::finish`] itself (that
    /// waits for this thread): hand the news to another thread.
    pub on_stop: Option<Box<dyn FnOnce() + Send>>,
}

/// Why a take stopped on its own.
#[derive(Debug)]
pub enum TakeStop {
    /// Writing `path` failed.
    Write { path: PathBuf, error: io::Error },
    /// Free space fell under the floor: `free` bytes were left.
    LowSpace { free: u64 },
}

impl TakeStop {
    /// The disk (or the user's quota on it) has no room left.
    pub fn disk_full(&self) -> bool {
        match self {
            TakeStop::Write { error, .. } => matches!(
                error.kind(),
                io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
            ),
            TakeStop::LowSpace { .. } => false,
        }
    }
}

/// How a take ended.
#[derive(Debug)]
pub struct TakeEnd {
    /// Every file closed with a valid header, with its length in frames.
    pub files: Written,
    /// Files whose header could not be finished, and why ([`repair_take`]
    /// can still bring them back once the disk allows).
    pub unfinished: Vec<(PathBuf, io::Error)>,
    /// Why the take stopped before it was asked to, if it did.
    pub stopped: Option<TakeStop>,
}

/// One open file of a running take.
struct OpenFile {
    path: PathBuf,
    channels: u16,
    ring: Consumer<f32>,
    sink: Box<dyn TakeSink>,
    /// Sample bytes written (the sink's position is `HEADER` + this).
    bytes: u64,
}

impl OpenFile {
    fn block(&self) -> u64 {
        4 * u64::from(self.channels.max(1))
    }

    /// Whole frames written.
    fn frames(&self) -> u64 {
        self.bytes / self.block()
    }

    /// Write `chunk` after what is there, counting every byte that lands
    /// (a full disk takes part of a write before it refuses the rest).
    fn append(&mut self, mut chunk: &[u8]) -> io::Result<()> {
        while !chunk.is_empty() {
            match self.sink.write(chunk) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.bytes += n as u64;
                    chunk = &chunk[n..];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Rewrite the header for the whole frames written and come back to the end.
    fn checkpoint(&mut self, rate: u32) -> io::Result<()> {
        let frames = self.frames();
        self.sink.seek(SeekFrom::Start(0))?;
        self.sink.write_all(&header(rate, self.channels, frames)?)?;
        self.sink.seek(SeekFrom::Start(HEADER + self.bytes))?;
        Ok(())
    }

    /// Close the file as a valid WAV of the whole frames written: a torn
    /// last frame is cut off, the header says what is there, and it all
    /// reaches the disk.
    fn close(&mut self, rate: u32) -> io::Result<u64> {
        let frames = self.frames();
        let whole = frames * self.block();
        if whole != self.bytes {
            self.sink.set_len(HEADER + whole)?;
            self.bytes = whole;
        }
        self.checkpoint(rate)?;
        self.sink.flush()?;
        self.sink.sync()?;
        Ok(frames)
    }
}

/// The disk thread of one take.
pub struct DiskWriter {
    stop: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<TakeEnd>>,
}

impl DiskWriter {
    pub fn start(files: Vec<TakeFile>, sample_rate: u32) -> io::Result<Self> {
        Self::start_with(files, sample_rate, TakeOptions::default())
    }

    /// Open every file (each gets a valid, empty WAV header before this
    /// returns, so a file that cannot be made refuses the take here) and
    /// start the disk thread.
    pub fn start_with(
        files: Vec<TakeFile>,
        sample_rate: u32,
        options: TakeOptions,
    ) -> io::Result<Self> {
        let TakeOptions {
            open,
            mut space,
            on_stop,
        } = options;
        let mut open = open.unwrap_or_else(|| {
            Box::new(|path: &Path| Ok(Box::new(File::create(path)?) as Box<dyn TakeSink>))
        });
        let mut files: Vec<OpenFile> = files
            .into_iter()
            .map(|f| {
                let mut sink = open(&f.path)?;
                sink.write_all(&header(sample_rate, f.channels, 0)?)?;
                Ok(OpenFile {
                    path: f.path,
                    channels: f.channels,
                    ring: f.ring,
                    sink,
                    bytes: 0,
                })
            })
            .collect::<io::Result<_>>()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let (asked, gave_up) = (stop.clone(), stopped.clone());
        let thread = std::thread::Builder::new()
            .name("bitdepth-disk".into())
            .spawn(move || {
                let why = write_take(&mut files, sample_rate, space.as_mut(), &asked);
                if why.is_some() {
                    gave_up.store(true, Relaxed);
                    if let Some(tell) = on_stop {
                        tell();
                    }
                }
                let mut end = TakeEnd {
                    files: Vec::with_capacity(files.len()),
                    unfinished: Vec::new(),
                    stopped: why,
                };
                for mut f in files {
                    match f.close(sample_rate) {
                        Ok(frames) => end.files.push((f.path, frames)),
                        Err(e) => end.unfinished.push((f.path, e)),
                    }
                }
                end
            })?;
        Ok(DiskWriter {
            stop,
            stopped,
            thread: Some(thread),
        })
    }

    /// The take stopped on its own (a failed write, low space, a full
    /// file): nothing more is being written, and [`finish`](Self::finish)
    /// says why.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Relaxed)
    }

    /// Drain what is left, finish every file's header and say how the
    /// take ended.
    pub fn finish(mut self) -> Result<TakeEnd, String> {
        self.stop.store(true, Relaxed);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(end)) => Ok(end),
            _ => Err("the disk writer stopped unexpectedly".into()),
        }
    }
}

impl Drop for DiskWriter {
    fn drop(&mut self) {
        // A take let go without `finish` still ends: its files are closed.
        self.stop.store(true, Relaxed);
    }
}

/// Drain every ring into its file until asked to stop (then once more, for
/// what is left). Returns why the take could not go on, if it could not.
fn write_take(
    files: &mut [OpenFile],
    rate: u32,
    mut space: Option<&mut SpaceGuard>,
    stop: &AtomicBool,
) -> Option<TakeStop> {
    let mut chunk: Vec<u8> = Vec::with_capacity(1 << 16);
    let (mut checkpointed, mut synced) = (Instant::now(), Instant::now());
    loop {
        let last = stop.load(Relaxed);
        for f in files.iter_mut() {
            chunk.clear();
            while let Some(x) = f.ring.pop() {
                chunk.extend_from_slice(&x.to_le_bytes());
            }
            if let Err(error) = f.append(&chunk) {
                return Some(TakeStop::Write {
                    path: f.path.clone(),
                    error,
                });
            }
        }
        if last {
            return None;
        }
        if checkpointed.elapsed() >= CHECKPOINT {
            checkpointed = Instant::now();
            let sync = synced.elapsed() >= SYNC;
            for f in files.iter_mut() {
                let kept = f
                    .checkpoint(rate)
                    .and_then(|()| if sync { f.sink.sync() } else { Ok(()) });
                if let Err(error) = kept {
                    return Some(TakeStop::Write {
                        path: f.path.clone(),
                        error,
                    });
                }
            }
            if sync {
                synced = Instant::now();
            }
            if let Some(guard) = space.as_deref_mut() {
                if let Some(free) = (guard.free)().filter(|free| *free < guard.floor) {
                    return Some(TakeStop::LowSpace { free });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Make a take file a crash or a kill left behind a valid WAV again: its
/// header is set from the file's real length (cut to whole frames). Returns
/// its length in frames. Only a file this module wrote is touched.
pub fn repair_take(path: &Path) -> io::Result<u64> {
    let not_a_take = || io::Error::new(io::ErrorKind::InvalidData, "not a Bitdepth take file");
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let len = file.metadata()?.len();
    let mut head = [0u8; stave_wav::HEADER];
    file.read_exact(&mut head).map_err(|_| not_a_take())?;
    let channels = u16::from_le_bytes([head[22], head[23]]);
    let rate = u32::from_le_bytes([head[24], head[25], head[26], head[27]]);
    // A header as `header` writes it, whatever its two sizes say.
    let ours = channels != 0
        && rate.checked_mul(4 * u32::from(channels)).is_some()
        && head[..4] == *b"RIFF"
        && header(rate, channels, 0).is_ok_and(|h| head[8..40] == h[8..40]);
    if !ours {
        return Err(not_a_take());
    }
    let block = 4 * u64::from(channels);
    let frames = (len - HEADER) / block;
    let fixed = header(rate, channels, frames)?;
    if fixed != head || len != HEADER + frames * block {
        file.set_len(HEADER + frames * block)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&fixed)?;
        file.sync_data()?;
    }
    Ok(frames)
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
        let end = DiskWriter::start(files, 44_100).unwrap().finish().unwrap();
        assert_eq!(end.files, [(path.clone(), 3)]);
        assert!(end.stopped.is_none() && end.unfinished.is_empty());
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
