//! A render tap's recording, on disk. A render can be long and tap every
//! track (a ten-minute song with 35 stems is ~9 GB of float audio), so a
//! tap never holds its audio in memory: it streams interleaved stereo
//! f32 to a temporary file, remembering only its length and where its
//! last audible sample fell. The finished [`Take`] reads it back in
//! chunks, and the file goes with it.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use super::wav;
use crate::media::Span;

/// Below this (−90 dBFS) a sample counts as silent.
pub const QUIET: f32 = 3.2e-5;
/// A sparse take leaves out stretches where no sample is above this
/// (2^-24, −144 dBFS: below a 24-bit file's last bit).
pub const HUSH: f32 = 1.0 / 16_777_216.0;
/// The shortest stretch a sparse take leaves out, frames (a shorter one
/// is kept, so a span is not cut up between notes).
pub const GAP: u64 = 1 << 16;
/// Frames a sparse take looks at at once.
const SPAN_BLOCK: usize = 1024;

/// The spans of a take `frames` long whose `SPAN_BLOCK`-frame blocks are
/// `loud` or not: every loud block kept, quiet runs shorter than `gap`
/// blocks kept too.
fn spans_of(loud: &[bool], frames: u64, gap: usize) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut i = 0;
    while i < loud.len() {
        if !loud[i] {
            i += 1;
            continue;
        }
        let a = i;
        // Extend across loud blocks and quiet runs shorter than `gap`.
        let mut b = i + 1;
        loop {
            while b < loud.len() && loud[b] {
                b += 1;
            }
            let q = (b..loud.len()).find(|&k| loud[k]).unwrap_or(loud.len());
            if q < loud.len() && q - b < gap {
                b = q;
            } else {
                break;
            }
        }
        let (at, end) = (
            (a * SPAN_BLOCK) as u64,
            ((b * SPAN_BLOCK) as u64).min(frames),
        );
        let offset = spans.last().map_or(0, |s| s.offset + s.len);
        spans.push(Span {
            at,
            offset,
            len: end - at,
        });
        i = b;
    }
    spans
}

/// Frames per read-back chunk (512 KiB of stereo f32).
const CHUNK: usize = 1 << 16;
/// Bytes per stereo frame.
const FRAME: u64 = 8;

/// A spool shared by its capture node (writing) and the render (reading).
pub type Recording = Arc<Mutex<Spool>>;

/// Where render spools live: one folder, files named `<pid>-<n>.f32`.
fn folder() -> PathBuf {
    std::env::temp_dir().join("bloom-render")
}

/// Remove spools left by Bloom processes that are no longer running (a
/// crash mid-render leaves its files behind).
#[cfg(not(target_arch = "wasm32"))]
pub fn sweep() {
    let Ok(dir) = std::fs::read_dir(folder()) else {
        return;
    };
    let me = std::process::id();
    for e in dir.flatten() {
        let name = e.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.split('-').next())
            .and_then(|p| p.parse::<u32>().ok());
        let alive = |pid: u32| pid == me || running(pid);
        if pid.is_none_or(|p| !alive(p)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Whether process `pid` is running.
#[cfg(unix)]
fn running(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Whether process `pid` is running.
#[cfg(windows)]
fn running(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: OpenProcess only queries; a handle it returns is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        // No such process; or one we may not look at (another user's), which is not a Bloom of ours.
        return false;
    }
    let mut code = 0u32;
    // SAFETY: `process` is open with query rights; `code` is ours to write.
    let asked = unsafe { GetExitCodeProcess(process, &mut code) };
    // SAFETY: `process` was opened above and is closed once.
    unsafe { CloseHandle(process) };
    asked != 0 && code == STILL_ACTIVE as u32
}

#[cfg(target_arch = "wasm32")]
pub fn sweep() {}

/// One tap's growing recording.
pub struct Spool {
    /// The file, until a [`Take`] takes it over.
    path: Option<PathBuf>,
    out: Option<BufWriter<File>>,
    scratch: Vec<u8>,
    frames: u64,
    /// One past the last frame with a sample above [`QUIET`].
    loud_end: u64,
    error: Option<String>,
}

impl Spool {
    pub fn new() -> Spool {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = folder().join(format!(
            "{}-{}.f32",
            std::process::id(),
            NEXT.fetch_add(1, Relaxed)
        ));
        Spool {
            path: Some(path),
            out: None,
            scratch: Vec::new(),
            frames: 0,
            loud_end: 0,
            error: None,
        }
    }

    /// Append `left` and `right` (equal lengths). A write error is kept
    /// for [`Spool::finish`]; frames are still counted, so every tap stays
    /// aligned with the transport.
    pub fn push(&mut self, left: &[f32], right: &[f32]) {
        let n = left.len().min(right.len());
        if let Some(i) = (0..n)
            .rev()
            .find(|&i| left[i].abs() > QUIET || right[i].abs() > QUIET)
        {
            self.loud_end = self.frames + i as u64 + 1;
        }
        self.frames += n as u64;
        if self.error.is_some() {
            return;
        }
        if self.out.is_none() {
            let Some(path) = &self.path else { return };
            let opened = std::fs::create_dir_all(folder()).and_then(|()| File::create(path));
            match opened {
                Ok(f) => self.out = Some(BufWriter::with_capacity(1 << 20, f)),
                Err(e) => {
                    self.error = Some(format!(
                        "could not make the render file {}: {e}",
                        path.display()
                    ));
                    return;
                }
            }
        }
        self.scratch.clear();
        for i in 0..n {
            self.scratch.extend_from_slice(&left[i].to_le_bytes());
            self.scratch.extend_from_slice(&right[i].to_le_bytes());
        }
        if let Some(out) = self.out.as_mut() {
            if let Err(e) = out.write_all(&self.scratch) {
                self.error = Some(format!(
                    "could not write the render (is the disk full?): {e}"
                ));
                self.out = None;
            }
        }
    }

    #[cfg(test)]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn loud_end(&self) -> u64 {
        self.loud_end
    }

    /// The recording from frame `skip`, `frames` long, as a [`Take`].
    pub fn finish(&mut self, skip: u64, frames: u64) -> Result<Take, String> {
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        if let Some(mut out) = self.out.take() {
            out.flush()
                .map_err(|e| format!("could not write the render (is the disk full?): {e}"))?;
        }
        let frames = frames.min(self.frames.saturating_sub(skip));
        Ok(Take {
            path: self.path.take(),
            skip,
            frames,
        })
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        self.out = None;
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// A finished stereo recording on disk; its file is removed when it drops.
pub struct Take {
    /// `None` only for an empty take (nothing was ever written).
    path: Option<PathBuf>,
    skip: u64,
    frames: u64,
}

impl Take {
    /// Number of aligned stereo frames in the recording.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Hand `each` the recording in order, a chunk of left and right at a time.
    pub fn read(
        &self,
        mut each: impl FnMut(&[f32], &[f32]) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.frames == 0 {
            return Ok(());
        }
        let path = self.path.as_deref().ok_or("the render file is missing")?;
        let fail = |e: std::io::Error| format!("could not read the render {}: {e}", path.display());
        let mut f = File::open(path).map_err(fail)?;
        f.seek(SeekFrom::Start(self.skip * FRAME)).map_err(fail)?;
        let mut f = BufReader::with_capacity(1 << 20, f);
        let (mut bytes, mut left, mut right) = (
            vec![0u8; CHUNK * FRAME as usize],
            Vec::with_capacity(CHUNK),
            Vec::with_capacity(CHUNK),
        );
        let mut rest = self.frames;
        while rest > 0 {
            let n = rest.min(CHUNK as u64) as usize;
            let b = &mut bytes[..n * FRAME as usize];
            f.read_exact(b).map_err(fail)?;
            left.clear();
            right.clear();
            for fr in b.chunks_exact(FRAME as usize) {
                left.push(f32::from_le_bytes([fr[0], fr[1], fr[2], fr[3]]));
                right.push(f32::from_le_bytes([fr[4], fr[5], fr[6], fr[7]]));
            }
            each(&left, &right)?;
            rest -= n as u64;
        }
        Ok(())
    }

    /// Write the take to `path` as a WAV, scaled by `gain`.
    pub fn write_wav(
        &self,
        path: &Path,
        rate: u32,
        format: wav::Format,
        gain: f32,
    ) -> Result<(), String> {
        let mut w = wav::Writer::create(path, 2, self.frames, rate, format)?;
        self.read(|l, r| w.put(&[l, r], gain))?;
        w.finish()
    }

    /// Write the take to `path` as a float WAV keeping only what is heard:
    /// stretches of at least `GAP` frames where no sample exceeds
    /// `HUSH` are left out, and a [`SPANS`](crate::media::file::SPANS)
    /// chunk says where each kept stretch plays (frames from the take's
    /// start). Returns the spans.
    pub fn write_sparse_wav(&self, path: &Path, rate: u32) -> Result<Vec<Span>, String> {
        // Which blocks are heard.
        let mut loud = Vec::new();
        let mut fill = 0usize;
        self.read(|l, r| {
            for (a, b) in l.iter().zip(r) {
                if fill % SPAN_BLOCK == 0 {
                    loud.push(false);
                }
                if a.abs() > HUSH || b.abs() > HUSH {
                    *loud.last_mut().unwrap_or(&mut false) = true;
                }
                fill += 1;
            }
            Ok(())
        })?;
        let spans = spans_of(&loud, self.frames, (GAP / SPAN_BLOCK as u64) as usize);
        let kept: u64 = spans.iter().map(|s| s.len).sum();
        let mut w = wav::Writer::create(path, 2, kept, rate, wav::Format::Float32)?;
        let (mut at, mut next) = (0u64, 0usize);
        self.read(|l, r| {
            let (a, b) = (at, at + l.len() as u64);
            while next < spans.len() && spans[next].at < b {
                let s = spans[next];
                let (x, y) = (s.at.max(a), (s.at + s.len).min(b));
                w.put(
                    &[
                        &l[(x - a) as usize..(y - a) as usize],
                        &r[(x - a) as usize..(y - a) as usize],
                    ],
                    1.0,
                )?;
                if s.at + s.len > b {
                    break;
                }
                next += 1;
            }
            at = b;
            Ok(())
        })?;
        let body: Vec<u8> = spans
            .iter()
            .flat_map(|s| [s.at, s.offset, s.len])
            .flat_map(u64::to_le_bytes)
            .collect();
        w.finish_with(crate::media::file::SPANS, &body)?;
        Ok(spans)
    }

    /// A take of `sides` (tests only).
    #[cfg(test)]
    pub fn from_samples(sides: &[Vec<f32>; 2]) -> Take {
        let mut s = Spool::new();
        s.push(&sides[0], &sides[1]);
        s.finish(0, s.frames()).unwrap()
    }

    /// The whole take in memory (tests only: a real render can be huge).
    #[cfg(test)]
    pub fn load(&self) -> [Vec<f32>; 2] {
        let mut out = [Vec::new(), Vec::new()];
        self.read(|l, r| {
            out[0].extend_from_slice(l);
            out[1].extend_from_slice(r);
            Ok(())
        })
        .unwrap();
        out
    }
}

impl Drop for Take {
    fn drop(&mut self) {
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod sparse_tests {
    use super::*;

    /// A sparse take keeps every heard sample where it played, leaves out
    /// long silences (and keeps short ones), and reads back through the
    /// media file layer.
    #[test]
    fn a_sparse_take_keeps_what_is_heard_where_it_was() {
        let n = 10 * GAP as usize;
        let mut l = vec![0.0f32; n];
        // Two notes a short gap apart, then a long silence, then a tail.
        l[1000..3000].fill(0.5);
        l[5000..6000].fill(-0.25);
        l[8 * GAP as usize..8 * GAP as usize + 10].fill(1.0e-3);
        let r: Vec<f32> = l.iter().map(|x| x * 0.5).collect();
        let take = Take::from_samples(&[l.clone(), r.clone()]);
        let dir = std::env::temp_dir().join(format!("bitdepth-sparse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("f.wav");
        let spans = take.write_sparse_wav(&p, 48_000).unwrap();
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert_eq!((spans[0].at, spans[0].offset), (0, 0));
        assert_eq!(spans[1].offset, spans[0].len);
        let layout = crate::media::file::Layout::open(&p).unwrap();
        assert_eq!(layout.spans.as_deref(), Some(&spans[..]));
        let kept = layout.read_all().unwrap();
        assert_eq!(
            kept[0].len() as u64,
            spans.iter().map(|s| s.len).sum::<u64>()
        );
        // Every frame of the take is either kept in place or silent.
        let mut back = [vec![0.0f32; n], vec![0.0f32; n]];
        for s in &spans {
            for c in 0..2 {
                back[c][s.at as usize..(s.at + s.len) as usize]
                    .copy_from_slice(&kept[c][s.offset as usize..(s.offset + s.len) as usize]);
            }
        }
        assert_eq!(back[0], l);
        assert_eq!(back[1], r);
        assert!(kept[0].len() < n / 2, "the silence is left out");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
