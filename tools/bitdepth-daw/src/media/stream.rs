//! Clip audio streamed from disk. A project's files are not held in
//! memory: each is cut into chunks of [`CHUNK`] frames, and a streamer
//! thread keeps loaded only the chunks near where each track's playlist
//! is (or will be: a few seconds ahead, and the loop start while looping),
//! dropping the rest. The audio thread never touches the disk, never
//! locks and never frees: it reads a loaded chunk through an atomic
//! pointer, and a chunk that is not loaded in time plays as silence (and
//! is counted, [`misses`]).
//!
//! Offline renders (export, bounce, freeze) borrow the engine and run as
//! fast as they can, so there a missing chunk is read on the spot by the
//! thread that wants it ([`set_offline`]): a render never misses.
//!
//! Freeing a chunk an audio thread may still be reading is avoided with
//! epochs: each playlist announces the epoch it entered its block in,
//! and a chunk taken out of its slot is freed only once every playlist
//! has left the blocks that began before it was taken out.

use std::collections::HashMap;
use std::fs::File;
use std::sync::atomic::{
    fence, AtomicBool, AtomicPtr, AtomicU64,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crate::Instant;

use super::file::Layout;

/// Frames a chunk (about 0.7 s at 44.1 kHz).
pub const CHUNK: usize = 1 << 15;
/// How far ahead of a playlist its chunks are loaded, seconds.
const AHEAD_S: f64 = 4.0;
/// How often the streamer looks (80 checks per 4-second lookahead window).
const TICK: Duration = Duration::from_millis(50);
/// A chunk no one wants is dropped after this long (so one wanted again
/// soon after, a loop's start, say, is not read twice).
const LINGER: Duration = Duration::from_secs(2);

/// One chunk slot: a pointer to `channels * CHUNK` planar samples, or null.
struct Slot {
    ptr: AtomicPtr<f32>,
    /// Milliseconds since the streamer started when it was last wanted.
    wanted: AtomicU64,
}

/// A file played from disk.
pub struct Streamed {
    layout: Layout,
    slots: Box<[Slot]>,
}

impl Streamed {
    fn chunk_len(&self) -> usize {
        self.layout.channels() * CHUNK
    }

    /// Read chunk `k` from the file.
    fn load(
        &self,
        k: usize,
        file: &mut Option<File>,
        scratch: &mut Vec<u8>,
    ) -> Result<Box<[f32]>, String> {
        let f = match file {
            Some(f) => f,
            None => file.insert(
                File::open(&self.layout.path)
                    .map_err(|e| format!("{}: {e}", self.layout.path.display()))?,
            ),
        };
        let mut buf = vec![0.0f32; self.chunk_len()].into_boxed_slice();
        let mut outs: Vec<&mut [f32]> = buf.chunks_exact_mut(CHUNK).collect();
        self.layout
            .read_into(f, (k * CHUNK) as u64, &mut outs, scratch)?;
        Ok(buf)
    }

    /// Put `chunk` in slot `k` unless one is there already.
    fn install(&self, k: usize, chunk: Box<[f32]>) {
        let p = Box::into_raw(chunk).cast::<f32>();
        if self.slots[k]
            .ptr
            .compare_exchange(std::ptr::null_mut(), p, SeqCst, Relaxed)
            .is_err()
        {
            // SAFETY: `p` came from `Box::into_raw` above and was never published.
            drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, self.chunk_len())) });
        } else {
            RESIDENT.fetch_add((self.chunk_len() * 4) as u64, Relaxed);
        }
    }
}

impl Drop for Streamed {
    fn drop(&mut self) {
        // No playlist holds this file any more (each holds an `Arc` of it),
        // so no reader can be inside a chunk.
        for s in self.slots.iter() {
            let p = s.ptr.swap(std::ptr::null_mut(), SeqCst);
            if !p.is_null() {
                RESIDENT.fetch_sub((self.chunk_len() * 4) as u64, Relaxed);
                // SAFETY: installed from `Box::into_raw` with this length.
                drop(unsafe {
                    Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, self.chunk_len()))
                });
            }
        }
    }
}

/// The samples of one audio file: in memory (renders made in the app:
/// a pitched clip, a test tone), or streamed from disk.
pub enum Samples {
    Resident(Box<[Vec<f32>]>),
    Streamed(Streamed),
}

/// One audio file's samples.
pub struct Audio {
    channels: usize,
    frames: u64,
    samples: Samples,
}

impl Audio {
    /// `channels` held in memory.
    pub fn resident(channels: Vec<Vec<f32>>) -> Arc<Audio> {
        let frames = channels.first().map_or(0, Vec::len) as u64;
        Arc::new(Audio {
            channels: channels.len(),
            frames,
            samples: Samples::Resident(channels.into_boxed_slice()),
        })
    }

    /// The file `layout` describes, streamed.
    pub fn streamed(layout: Layout) -> Arc<Audio> {
        let n = layout.header.frames.div_ceil(CHUNK as u64) as usize;
        let slots = (0..n)
            .map(|_| Slot {
                ptr: AtomicPtr::new(std::ptr::null_mut()),
                wanted: AtomicU64::new(0),
            })
            .collect();
        let a = Arc::new(Audio {
            channels: layout.channels(),
            frames: layout.header.frames,
            samples: Samples::Streamed(Streamed { layout, slots }),
        });
        streamer()
            .files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::downgrade(&a));
        a
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Whether the samples come from disk.
    pub fn is_streamed(&self) -> bool {
        matches!(self.samples, Samples::Streamed(_))
    }

    /// Frames `from..from + out[0].len()` of every channel (silence past
    /// the end), off the audio thread: read from memory or the file.
    pub fn read(&self, from: u64, out: &mut [&mut [f32]]) -> Result<(), String> {
        match &self.samples {
            Samples::Resident(ch) => {
                for (c, o) in out.iter_mut().enumerate() {
                    let src = ch.get(c).map_or(&[][..], |v| v.as_slice());
                    let a = (from as usize).min(src.len());
                    let n = o.len().min(src.len() - a);
                    o[..n].copy_from_slice(&src[a..a + n]);
                    o[n..].fill(0.0);
                }
                Ok(())
            }
            Samples::Streamed(s) => {
                let mut f = File::open(&s.layout.path)
                    .map_err(|e| format!("{}: {e}", s.layout.path.display()))?;
                s.layout.read_into(&mut f, from, out, &mut Vec::new())
            }
        }
    }

    /// As [`read`](Self::read), keeping the open file and the byte scratch
    /// in `file` and `scratch` between calls (a reader that seeks around
    /// one file many times, such as an ARA plug-in's analysis).
    pub fn read_kept(
        &self,
        file: &mut Option<File>,
        scratch: &mut Vec<u8>,
        from: u64,
        out: &mut [&mut [f32]],
    ) -> Result<(), String> {
        match &self.samples {
            Samples::Resident(_) => self.read(from, out),
            Samples::Streamed(s) => {
                if file.is_none() {
                    *file = Some(
                        File::open(&s.layout.path)
                            .map_err(|e| format!("{}: {e}", s.layout.path.display()))?,
                    );
                }
                let Some(f) = file.as_mut() else {
                    return Err("no file".into());
                };
                s.layout.read_into(f, from, out, scratch)
            }
        }
    }

    /// Every channel, whole (off the audio thread).
    pub fn to_channels(&self) -> Result<Vec<Vec<f32>>, String> {
        match &self.samples {
            Samples::Resident(ch) => Ok(ch.to_vec()),
            Samples::Streamed(s) => s.layout.read_all(),
        }
    }

    /// Copy `out.len()` unity-gain samples directly into `out` (zeroing any
    /// missing chunk or tail past EOF) without pre-zeroing or per-sample fade math.
    pub fn copy_unity_into(&self, c: usize, from: u64, out: &mut [f32]) -> bool {
        let len = out.len();
        let end = (from + len as u64).min(self.frames);
        if from >= end {
            out.fill(0.0);
            return true;
        }
        let filled = (end - from) as usize;
        let ok = match &self.samples {
            Samples::Resident(ch) => {
                out[..filled].copy_from_slice(&ch[c][from as usize..end as usize]);
                true
            }
            Samples::Streamed(s) => {
                let mut ok = true;
                let mut at = from;
                while at < end {
                    let k = (at / CHUNK as u64) as usize;
                    let run_end = end.min((k as u64 + 1) * CHUNK as u64);
                    let run_len = (run_end - at) as usize;
                    let base = (at - from) as usize;
                    let mut p = s.slots[k].ptr.load(Acquire);
                    if p.is_null() && OFFLINE.load(Relaxed) {
                        if let Ok(chunk) = s.load(k, &mut None, &mut Vec::new()) {
                            s.install(k, chunk);
                        }
                        p = s.slots[k].ptr.load(Acquire);
                    }
                    if p.is_null() {
                        out[base..base + run_len].fill(0.0);
                        ok = false;
                    } else {
                        // SAFETY: a published chunk holds `channels * CHUNK`
                        // samples and is not freed while this reader is
                        // inside its block (the epoch protocol above).
                        let chunk = unsafe { std::slice::from_raw_parts(p.add(c * CHUNK), CHUNK) };
                        let off = (at % CHUNK as u64) as usize;
                        out[base..base + run_len].copy_from_slice(&chunk[off..off + run_len]);
                    }
                    at = run_end;
                }
                if !ok {
                    MISSES.fetch_add(1, Relaxed);
                }
                ok
            }
        };
        if filled < len {
            out[filled..].fill(0.0);
        }
        ok
    }

    /// On a playlist's block (inside [`Feed::enter`]): add frames
    /// `from..from + out.len()` of channel `c`, each times `gain(i)` (i
    /// counting from 0), into `out`. Returns false if some of it was not
    /// loaded (that part plays as silence).
    #[inline]
    pub fn mix_into(
        &self,
        c: usize,
        from: u64,
        out: &mut [f32],
        gain: impl Fn(usize) -> f32,
    ) -> bool {
        let end = (from + out.len() as u64).min(self.frames);
        match &self.samples {
            Samples::Resident(ch) => {
                let src = &ch[c];
                for (i, song) in (from..end).enumerate() {
                    out[i] += src[song as usize] * gain(i);
                }
                true
            }
            Samples::Streamed(s) => {
                let mut ok = true;
                let mut at = from;
                while at < end {
                    let k = (at / CHUNK as u64) as usize;
                    let run_end = end.min((k as u64 + 1) * CHUNK as u64);
                    let mut p = s.slots[k].ptr.load(Acquire);
                    if p.is_null() && OFFLINE.load(Relaxed) {
                        if let Ok(chunk) = s.load(k, &mut None, &mut Vec::new()) {
                            s.install(k, chunk);
                        }
                        p = s.slots[k].ptr.load(Acquire);
                    }
                    if p.is_null() {
                        ok = false;
                    } else {
                        // SAFETY: a published chunk holds `channels * CHUNK`
                        // samples and is not freed while this reader is
                        // inside its block (the epoch protocol above).
                        let chunk = unsafe { std::slice::from_raw_parts(p.add(c * CHUNK), CHUNK) };
                        let base = (at - from) as usize;
                        let off = (at % CHUNK as u64) as usize;
                        for (j, x) in chunk[off..off + (run_end - at) as usize].iter().enumerate() {
                            out[base + j] += x * gain(base + j);
                        }
                    }
                    at = run_end;
                }
                if !ok {
                    MISSES.fetch_add(1, Relaxed);
                }
                ok
            }
        }
    }
}

/// What a playlist plays, and where it is: the streamer reads this to
/// know which chunks to keep loaded.
pub struct Feed {
    /// The epoch this playlist's current block began in (0: not in one).
    epoch: AtomicU64,
    position: AtomicU64,
    /// The loop's start frame + 1 while looping (0: not looping).
    loop_start: AtomicU64,
    /// (file, song start, file offset, length) per region, frames.
    regions: Vec<(Arc<Audio>, u64, u64, u64)>,
}

impl Feed {
    /// A feed over `regions`, registered with the streamer.
    pub fn new(regions: Vec<(Arc<Audio>, u64, u64, u64)>) -> Arc<Feed> {
        let f = Arc::new(Feed {
            epoch: AtomicU64::new(0),
            position: AtomicU64::new(0),
            loop_start: AtomicU64::new(0),
            regions,
        });
        if f.regions.iter().any(|r| r.0.is_streamed()) {
            let s = streamer();
            s.feeds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Arc::downgrade(&f));
            s.wake();
        }
        f
    }

    /// Begin a block at song frame `position` (`loop_start` while looping):
    /// chunks read until [`Feed::leave`] stay alive.
    #[inline]
    pub fn enter(&self, position: u64, loop_start: Option<u64>) {
        self.epoch.store(EPOCH.load(SeqCst), SeqCst);
        fence(SeqCst);
        self.position.store(position, Relaxed);
        self.loop_start
            .store(loop_start.map_or(0, |s| s + 1), Relaxed);
    }

    /// End the block begun with [`Feed::enter`].
    #[inline]
    pub fn leave(&self) {
        self.epoch.store(0, Release);
    }
}

/// The epoch: bumped each time chunks are taken out of their slots.
static EPOCH: AtomicU64 = AtomicU64::new(1);
/// Reads that found a chunk not loaded, since the process started.
static MISSES: AtomicU64 = AtomicU64::new(0);
/// Bytes of chunks loaded now.
static RESIDENT: AtomicU64 = AtomicU64::new(0);
/// Whether an offline render has the engine (a miss reads on the spot).
static OFFLINE: AtomicBool = AtomicBool::new(false);
/// A position the playhead is about to jump to (song frame + 1; 0: none):
/// the streamer loads every feed's chunks there before the jump.
static CUE: AtomicU64 = AtomicU64::new(0);
/// Bumped per cue; the streamer stores the generation it has served.
static CUE_GEN: AtomicU64 = AtomicU64::new(0);
static CUE_SERVED: AtomicU64 = AtomicU64::new(0);

/// Load what every playlist will read from song frame `position` before
/// the playhead moves there, waiting at most `timeout`. Without this the
/// first blocks after a jump play their streamed clips as silence. True
/// when the chunks were ready in time.
pub fn cue(position: u64, timeout: Duration) -> bool {
    let Some(s) = STREAMER.get() else { return true };
    CUE.store(position + 1, SeqCst);
    let gen = CUE_GEN.fetch_add(1, SeqCst) + 1;
    s.wake();
    let until = Instant::now() + timeout;
    while CUE_SERVED.load(Acquire) < gen {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

/// Reads by an audio thread that found their chunk not loaded (it played
/// silence), since the process started.
pub fn misses() -> u64 {
    MISSES.load(Relaxed)
}

/// Bytes of streamed audio loaded now.
pub fn resident_bytes() -> u64 {
    RESIDENT.load(Relaxed)
}

/// Mark an offline render running (or over): while it runs, a chunk not
/// loaded is read by the thread that wants it.
pub fn set_offline(on: bool) {
    OFFLINE.store(on, SeqCst);
}

struct Streamer {
    files: Mutex<Vec<Weak<Audio>>>,
    feeds: Mutex<Vec<Weak<Feed>>>,
    wake: (Mutex<bool>, std::sync::Condvar),
}

impl Streamer {
    fn wake(&self) {
        *self
            .wake
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.wake.1.notify_one();
    }
}

static STREAMER: OnceLock<Streamer> = OnceLock::new();

fn streamer() -> &'static Streamer {
    let mut started = false;
    let s = STREAMER.get_or_init(|| {
        started = true;
        Streamer {
            files: Mutex::new(Vec::new()),
            feeds: Mutex::new(Vec::new()),
            wake: (Mutex::new(false), std::sync::Condvar::new()),
        }
    });
    if started {
        let _ = std::thread::Builder::new()
            .name("bitdepth-stream".into())
            .spawn(move || run(s));
    }
    s
}

/// The streamer thread.
fn run(s: &'static Streamer) {
    let t0 = Instant::now();
    let mut retired: Vec<(u64, *mut f32, usize)> = Vec::new();
    let mut scratch = Vec::new();
    loop {
        {
            let g = s
                .wake
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (mut g, _) = s
                .wake
                .1
                .wait_timeout_while(g, TICK, |w| !*w)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *g = false;
        }
        let now = t0.elapsed().as_millis() as u64 + 1;
        let gen = CUE_GEN.load(SeqCst);
        let cue = CUE.load(SeqCst).checked_sub(1);
        let feeds: Vec<Arc<Feed>> = {
            let mut l = s
                .feeds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            l.retain(|w| w.strong_count() > 0);
            l.iter().filter_map(Weak::upgrade).collect()
        };
        // Every chunk wanted now, nearest the playhead first.
        let mut wants: Vec<(u64, *const Audio, usize)> = Vec::new();
        let mut keep: HashMap<*const Audio, Arc<Audio>> = HashMap::new();
        for f in &feeds {
            let pos = f.position.load(Relaxed);
            let mut windows = vec![(pos, 0u64)];
            if let Some(c) = cue {
                windows.push((c, 0));
            }
            if let Some(ls) = f.loop_start.load(Relaxed).checked_sub(1) {
                windows.push((ls, 0));
            }
            for (audio, start, offset, len) in &f.regions {
                let Samples::Streamed(st) = &audio.samples else {
                    continue;
                };
                let ahead = (AHEAD_S * f64::from(st.layout.header.format.rate)) as u64;
                for &(at, _) in &windows {
                    let (a, b) = (at.max(*start), (at + ahead).min(start + len));
                    if a >= b {
                        continue;
                    }
                    let (fa, fb) = (
                        offset + (a - start),
                        (offset + (b - start)).min(audio.frames),
                    );
                    if fa >= fb {
                        continue;
                    }
                    for k in (fa / CHUNK as u64)..=((fb - 1) / CHUNK as u64) {
                        let dist = (k * CHUNK as u64 + CHUNK as u64).saturating_sub(fa);
                        wants.push((a - at + dist, Arc::as_ptr(audio), k as usize));
                    }
                    keep.entry(Arc::as_ptr(audio))
                        .or_insert_with(|| audio.clone());
                }
            }
        }
        wants.sort_unstable_by_key(|w| w.0);
        for &(_, a, k) in &wants {
            let Samples::Streamed(st) = &keep[&a].samples else {
                continue;
            };
            st.slots[k].wanted.store(now, Relaxed);
            if st.slots[k].ptr.load(Acquire).is_null() {
                if let Ok(chunk) = st.load(k, &mut None, &mut scratch) {
                    st.install(k, chunk);
                }
            }
        }
        drop(keep);
        // Served: the chunks at the cue `gen` named are loaded (or failed to
        // load). `gen` was read before `CUE`, and `cue` stores `CUE` before
        // bumping the generation, so this pass saw that cue or a later one.
        // The cue stays set (its window stays loaded) until the next one.
        if cue.is_some() {
            CUE_SERVED.fetch_max(gen, Release);
        }
        // Take out the chunks no one has wanted for a while.
        let files: Vec<Arc<Audio>> = {
            let mut l = s
                .files
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            l.retain(|w| w.strong_count() > 0);
            l.iter().filter_map(Weak::upgrade).collect()
        };
        let linger = LINGER.as_millis() as u64;
        let mut took = false;
        for a in &files {
            let Samples::Streamed(st) = &a.samples else {
                continue;
            };
            for slot in st.slots.iter() {
                if slot.ptr.load(Relaxed).is_null() {
                    continue;
                }
                let w = slot.wanted.load(Relaxed);
                if w == 0 {
                    // Loaded by an offline render: wanted from now.
                    slot.wanted.store(now, Relaxed);
                } else if now.saturating_sub(w) > linger {
                    let p = slot.ptr.swap(std::ptr::null_mut(), SeqCst);
                    if !p.is_null() {
                        retired.push((0, p, st.chunk_len()));
                        took = true;
                    }
                }
            }
        }
        if took {
            let e = EPOCH.fetch_add(1, SeqCst);
            for r in retired.iter_mut().filter(|r| r.0 == 0) {
                r.0 = e;
            }
        }
        fence(SeqCst);
        // Free what no playlist can still be reading: every feed is out of
        // its block, or entered it after the chunk was taken out.
        let busy: Vec<u64> = feeds
            .iter()
            .map(|f| f.epoch.load(SeqCst))
            .filter(|&e| e != 0)
            .collect();
        retired.retain(|&(e, p, len)| {
            if busy.iter().any(|&b| b <= e) {
                return true;
            }
            RESIDENT.fetch_sub((len * 4) as u64, Relaxed);
            // SAFETY: taken out of its slot, and no reader can hold it.
            drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, len)) });
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(path: &std::path::Path, frames: usize) -> Vec<f32> {
        let data: Vec<f32> = (0..frames).map(|i| (i as f32 * 0.001).sin()).collect();
        let mut file = Vec::new();
        stave_wav::write(&mut file, 48_000, stave_wav::Sample::F32, &[&data]).unwrap();
        std::fs::write(path, file).unwrap();
        data
    }

    /// The streamer loads the chunks around a playlist's position, an
    /// offline read never misses, and chunks no one wants are let go.
    #[test]
    fn chunks_follow_the_playhead() {
        let dir = std::env::temp_dir().join(format!("bitdepth-stream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.wav");
        let data = wav(&p, CHUNK * 20 + 100);
        let a = Audio::streamed(Layout::open(&p).unwrap());
        let feed = Feed::new(vec![(a.clone(), 0, 0, a.frames())]);
        let mut out = vec![0.0f32; 300];
        // The streamer has the start loaded within a few ticks.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            feed.enter(0, None);
            out.fill(0.0);
            let ok = a.mix_into(0, 0, &mut out, |_| 1.0);
            feed.leave();
            if ok {
                break;
            }
            assert!(Instant::now() < deadline, "the start never loaded");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(&out[..], &data[..300]);
        // Far ahead (not loaded yet), offline: read on the spot.
        set_offline(true);
        let at = (CHUNK * 15 - 10) as u64;
        feed.enter(at, None);
        out.fill(0.0);
        assert!(a.mix_into(0, at, &mut out, |i| if i == 0 { 0.5 } else { 1.0 }));
        feed.leave();
        assert_eq!(out[0], data[at as usize] * 0.5);
        assert_eq!(&out[1..], &data[at as usize + 1..at as usize + 300]);
        // Past the end reads silence.
        let mut tail = vec![0.0f32; 300];
        feed.enter(at, None);
        assert!(a.mix_into(0, (CHUNK * 20) as u64, &mut tail, |_| 1.0));
        feed.leave();
        set_offline(false);
        assert_eq!(&tail[..100], &data[CHUNK * 20..]);
        assert!(tail[100..].iter().all(|x| *x == 0.0));
        drop(feed);
        drop(a);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
