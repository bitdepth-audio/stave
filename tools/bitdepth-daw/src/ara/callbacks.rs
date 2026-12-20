//! The host interfaces an ARA document controller calls back: audio
//! access (its analysis reads the clips' files at random), archiving
//! (its edits saved with the project), content access (the project's
//! tempo and bars), model updates (analysis and edits, so the project
//! knows it has unsaved work) and playback requests (its transport
//! buttons). Every callback is `extern "C"` and must not unwind: none
//! of them can panic (no unwrap, poisoned locks are taken over).
//!
//! Host references are pointers to the objects below, owned by the
//! [`Document`](super::document::Document) that handed them out.

use std::ffi::{c_void, CString};
use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use stave_host::plugin::ara::sys::{self, HostRef};

use crate::media::Audio;

/// `BLOOM_ARA_TRACE=1` prints every callback (to find what a plug-in
/// asked last before misbehaving).
fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("BLOOM_ARA_TRACE").is_some())
}

macro_rules! trace {
    ($($arg:tt)*) => {
        if tracing() {
            eprintln!("ara cb: {}", format_args!($($arg)*));
        }
    };
}

/// A transport request from the plug-in's own UI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Play,
    Stop,
    /// Seconds into the song.
    Locate(f64),
    /// Seconds, start and length.
    Cycle(f64, f64),
    EnableCycle(bool),
}

/// One document's state the callbacks reach (every controller host
/// reference points here, and the musical context's too).
#[derive(Default)]
pub struct Shared {
    /// The project tempo (bits of an f64), for tempo and bar readers.
    tempo: AtomicU64,
    /// The meter as (numerator, denominator), for bar readers.
    meter: AtomicU64,
    requests: Mutex<Vec<Request>>,
    /// The plug-in reported a change to what it stores (an edit, an
    /// analysis result): the archive is out of date.
    changed: AtomicBool,
    /// Last analysis progress per audio source host ref, 0..1 (1 done).
    progress: Mutex<Vec<(usize, f32)>>,
}

fn take<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    pub fn set_tempo(&self, bpm: f64, meter: (u32, u32)) {
        self.tempo.store(bpm.to_bits(), Ordering::Relaxed);
        let packed = (u64::from(meter.0) << 32) | u64::from(meter.1);
        self.meter.store(packed, Ordering::Relaxed);
    }

    fn tempo(&self) -> f64 {
        let t = f64::from_bits(self.tempo.load(Ordering::Relaxed));
        if t.is_finite() && t > 0.0 {
            t
        } else {
            120.0
        }
    }

    fn meter(&self) -> (i32, i32) {
        let m = self.meter.load(Ordering::Relaxed);
        let (n, d) = ((m >> 32) as i32, (m & 0xffff_ffff) as i32);
        if n > 0 && d > 0 {
            (n, d)
        } else {
            (4, 4)
        }
    }

    pub fn take_requests(&self) -> Vec<Request> {
        std::mem::take(&mut *take(&self.requests))
    }

    fn request(&self, r: Request) {
        take(&self.requests).push(r);
    }

    /// Whether the archive went out of date since the last call.
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }

    pub fn mark_changed(&self) {
        self.changed.store(true, Ordering::Release);
    }

    /// The analysis still running: sources not yet done, mean progress.
    pub fn analysis(&self) -> (usize, f32) {
        let p = take(&self.progress);
        let open: Vec<f32> = p.iter().map(|&(_, v)| v).filter(|&v| v < 1.0).collect();
        let mean = if open.is_empty() {
            1.0
        } else {
            open.iter().sum::<f32>() / open.len() as f32
        };
        (open.len(), mean)
    }

    fn set_progress(&self, source: usize, value: f32) {
        let mut p = take(&self.progress);
        match p.iter_mut().find(|(s, _)| *s == source) {
            Some(slot) => slot.1 = value,
            None => p.push((source, value)),
        }
    }
}

/// What an audio source host reference points at: its samples.
pub struct SourceHost {
    pub audio: Arc<Audio>,
    pub channels: usize,
    pub frames: u64,
}

/// An audio reader: one file handle and scratch, used by one thread at a
/// time (the API's rule), so it needs no lock.
struct Reader {
    audio: Arc<Audio>,
    channels: usize,
    use_64: bool,
    file: Option<File>,
    scratch: Vec<u8>,
    planar: Vec<Vec<f32>>,
}

/// An archive being read: its bytes and the id it was written under.
pub struct ArchiveIn {
    pub bytes: Arc<Vec<u8>>,
    pub id: CString,
}

/// A content reader's events, laid out as the API's event structs.
enum Content {
    Tempo(Vec<sys::ARAContentTempoEntry>),
    Bars(Vec<sys::ARAContentBarSignature>),
}

/// # Safety (for every function below)
/// The plug-in passes back the host references this module handed out,
/// which stay live for the calls the API allows on them.
unsafe fn shared<'a>(r: HostRef) -> Option<&'a Shared> {
    // SAFETY: the caller's contract: `r` is the document's `Shared`.
    unsafe { r.cast::<Shared>().as_ref() }
}

// ---- audio access ----------------------------------------------------------

unsafe extern "C" fn create_audio_reader(
    _: HostRef,
    source: HostRef,
    use_64: sys::ARABool,
) -> HostRef {
    trace!("create_audio_reader source={source:?} use_64={use_64}");
    // SAFETY: the plug-in passes the source host ref it was given.
    let Some(s) = (unsafe { source.cast::<SourceHost>().as_ref() }) else {
        return std::ptr::null_mut();
    };
    let reader = Box::new(Reader {
        audio: Arc::clone(&s.audio),
        channels: s.channels,
        use_64: use_64 != sys::FALSE,
        file: None,
        scratch: Vec::new(),
        planar: Vec::new(),
    });
    Box::into_raw(reader).cast()
}

unsafe extern "C" fn read_audio_samples(
    _: HostRef,
    reader: HostRef,
    position: sys::ARASamplePosition,
    count: sys::ARASampleCount,
    buffers: *const *mut c_void,
) -> sys::ARABool {
    trace!("read_audio_samples reader={reader:?} pos={position} count={count}");
    // SAFETY: a reader this module made, used by one thread at a time.
    let Some(r) = (unsafe { reader.cast::<Reader>().as_mut() }) else {
        return sys::FALSE;
    };
    let (Ok(n), Ok(from)) = (usize::try_from(count), u64::try_from(position)) else {
        return sys::FALSE;
    };
    if buffers.is_null() {
        return sys::FALSE;
    }
    // SAFETY: the plug-in passes one buffer pointer per channel.
    let outs = unsafe { std::slice::from_raw_parts(buffers, r.channels) };
    let ok = if r.use_64 {
        r.planar.resize_with(r.channels, Vec::new);
        for p in &mut r.planar {
            p.clear();
            p.resize(n, 0.0);
        }
        let mut slices: Vec<&mut [f32]> = r.planar.iter_mut().map(Vec::as_mut_slice).collect();
        let ok = r
            .audio
            .read_kept(&mut r.file, &mut r.scratch, from, &mut slices)
            .is_ok();
        for (c, &out) in outs.iter().enumerate() {
            // SAFETY: the plug-in's buffer holds `n` doubles.
            let out = unsafe { std::slice::from_raw_parts_mut(out.cast::<f64>(), n) };
            for (o, &v) in out.iter_mut().zip(&r.planar[c]) {
                *o = f64::from(v);
            }
        }
        ok
    } else {
        let mut slices: Vec<&mut [f32]> = outs
            .iter()
            // SAFETY: the plug-in's buffer holds `n` floats.
            .map(|&out| unsafe { std::slice::from_raw_parts_mut(out.cast::<f32>(), n) })
            .collect();
        let ok = r
            .audio
            .read_kept(&mut r.file, &mut r.scratch, from, &mut slices)
            .is_ok();
        if !ok {
            for s in &mut slices {
                s.fill(0.0);
            }
        }
        ok
    };
    if ok {
        sys::TRUE
    } else {
        sys::FALSE
    }
}

unsafe extern "C" fn destroy_audio_reader(_: HostRef, reader: HostRef) {
    trace!("destroy_audio_reader {reader:?}");
    if !reader.is_null() {
        // SAFETY: made by `create_audio_reader`, destroyed once.
        drop(unsafe { Box::from_raw(reader.cast::<Reader>()) });
    }
}

pub static AUDIO_ACCESS: sys::ARAAudioAccessControllerInterface =
    sys::ARAAudioAccessControllerInterface {
        struct_size: std::mem::size_of::<sys::ARAAudioAccessControllerInterface>(),
        create_audio_reader_for_source: Some(create_audio_reader),
        read_audio_samples: Some(read_audio_samples),
        destroy_audio_reader: Some(destroy_audio_reader),
    };

// ---- archiving -------------------------------------------------------------

unsafe extern "C" fn get_archive_size(_: HostRef, reader: HostRef) -> sys::ARASize {
    trace!("get_archive_size");
    // SAFETY: an `ArchiveIn` this module handed out for the call.
    unsafe { reader.cast::<ArchiveIn>().as_ref() }.map_or(0, |a| a.bytes.len())
}

unsafe extern "C" fn read_archive(
    _: HostRef,
    reader: HostRef,
    position: sys::ARASize,
    length: sys::ARASize,
    buffer: *mut u8,
) -> sys::ARABool {
    trace!("read_archive pos={position} len={length}");
    // SAFETY: as above.
    let Some(a) = (unsafe { reader.cast::<ArchiveIn>().as_ref() }) else {
        return sys::FALSE;
    };
    let Some(src) = position
        .checked_add(length)
        .and_then(|end| a.bytes.get(position..end))
    else {
        return sys::FALSE;
    };
    if buffer.is_null() {
        return sys::FALSE;
    }
    // SAFETY: the plug-in's buffer holds `length` bytes.
    unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), buffer, length) };
    sys::TRUE
}

unsafe extern "C" fn write_archive(
    _: HostRef,
    writer: HostRef,
    position: sys::ARASize,
    length: sys::ARASize,
    buffer: *const u8,
) -> sys::ARABool {
    trace!("write_archive pos={position} len={length}");
    // SAFETY: a `Vec<u8>` this module handed out for the store call.
    let Some(out) = (unsafe { writer.cast::<Vec<u8>>().as_mut() }) else {
        return sys::FALSE;
    };
    let Some(end) = position.checked_add(length) else {
        return sys::FALSE;
    };
    if buffer.is_null() && length > 0 {
        return sys::FALSE;
    }
    if out.len() < end {
        out.resize(end, 0);
    }
    if length > 0 {
        // SAFETY: the plug-in's buffer holds `length` bytes.
        let src = unsafe { std::slice::from_raw_parts(buffer, length) };
        out[position..end].copy_from_slice(src);
    }
    sys::TRUE
}

unsafe extern "C" fn archiving_progress(_: HostRef, _: f32) {}

unsafe extern "C" fn get_document_archive_id(_: HostRef, reader: HostRef) -> sys::ARAPersistentID {
    trace!("get_document_archive_id");
    // SAFETY: as in `get_archive_size`.
    unsafe { reader.cast::<ArchiveIn>().as_ref() }.map_or(std::ptr::null(), |a| a.id.as_ptr())
}

pub static ARCHIVING: sys::ARAArchivingControllerInterface = sys::ARAArchivingControllerInterface {
    struct_size: std::mem::size_of::<sys::ARAArchivingControllerInterface>(),
    get_archive_size: Some(get_archive_size),
    read_bytes_from_archive: Some(read_archive),
    write_bytes_to_archive: Some(write_archive),
    notify_document_archiving_progress: Some(archiving_progress),
    notify_document_unarchiving_progress: Some(archiving_progress),
    get_document_archive_id: Some(get_document_archive_id),
};

// ---- content access: the project's tempo and bars --------------------------

fn provides(t: sys::ARAContentType) -> bool {
    t == sys::CONTENT_TYPE_TEMPO_ENTRIES || t == sys::CONTENT_TYPE_BAR_SIGNATURES
}

unsafe extern "C" fn context_available(
    _: HostRef,
    _: HostRef,
    t: sys::ARAContentType,
) -> sys::ARABool {
    trace!("context_available type={t}");
    if provides(t) {
        sys::TRUE
    } else {
        sys::FALSE
    }
}

unsafe extern "C" fn context_grade(
    _: HostRef,
    _: HostRef,
    _: sys::ARAContentType,
) -> sys::ARAContentGrade {
    trace!("context_grade");
    // The user set the tempo and meter: approved.
    sys::CONTENT_GRADE_APPROVED
}

unsafe extern "C" fn create_context_reader(
    controller: HostRef,
    _: HostRef,
    t: sys::ARAContentType,
    _: *const sys::ARAContentTimeRange,
) -> HostRef {
    trace!("create_context_reader type={t}");
    // SAFETY: the controller host ref is the document's `Shared`.
    let Some(s) = (unsafe { shared(controller) }) else {
        return std::ptr::null_mut();
    };
    let content = match t {
        // A constant tempo: two entries one quarter apart, as the API asks.
        sys::CONTENT_TYPE_TEMPO_ENTRIES => Content::Tempo(vec![
            sys::ARAContentTempoEntry {
                time_position: 0.0,
                quarter_position: 0.0,
            },
            sys::ARAContentTempoEntry {
                time_position: 60.0 / s.tempo(),
                quarter_position: 1.0,
            },
        ]),
        sys::CONTENT_TYPE_BAR_SIGNATURES => {
            let (numerator, denominator) = s.meter();
            Content::Bars(vec![sys::ARAContentBarSignature {
                numerator,
                denominator,
                position: 0.0,
            }])
        }
        _ => return std::ptr::null_mut(),
    };
    Box::into_raw(Box::new(content)).cast()
}

unsafe extern "C" fn source_available(
    _: HostRef,
    _: HostRef,
    _: sys::ARAContentType,
) -> sys::ARABool {
    trace!("source_available");
    sys::FALSE
}

unsafe extern "C" fn source_grade(
    _: HostRef,
    _: HostRef,
    _: sys::ARAContentType,
) -> sys::ARAContentGrade {
    trace!("source_grade");
    sys::CONTENT_GRADE_INITIAL
}

unsafe extern "C" fn create_source_reader(
    _: HostRef,
    _: HostRef,
    _: sys::ARAContentType,
    _: *const sys::ARAContentTimeRange,
) -> HostRef {
    trace!("create_source_reader");
    std::ptr::null_mut()
}

unsafe extern "C" fn reader_count(_: HostRef, reader: HostRef) -> i32 {
    trace!("reader_count {reader:?}");
    // SAFETY: a `Content` this module made.
    match unsafe { reader.cast::<Content>().as_ref() } {
        Some(Content::Tempo(v)) => v.len() as i32,
        Some(Content::Bars(v)) => v.len() as i32,
        None => 0,
    }
}

unsafe extern "C" fn reader_event(_: HostRef, reader: HostRef, index: i32) -> *const c_void {
    trace!("reader_event {reader:?} {index}");
    let Ok(i) = usize::try_from(index) else {
        return std::ptr::null();
    };
    // SAFETY: a `Content` this module made; the event lives with it.
    match unsafe { reader.cast::<Content>().as_ref() } {
        Some(Content::Tempo(v)) => v.get(i).map_or(std::ptr::null(), |e| {
            (e as *const sys::ARAContentTempoEntry).cast()
        }),
        Some(Content::Bars(v)) => v.get(i).map_or(std::ptr::null(), |e| {
            (e as *const sys::ARAContentBarSignature).cast()
        }),
        None => std::ptr::null(),
    }
}

unsafe extern "C" fn destroy_reader(_: HostRef, reader: HostRef) {
    trace!("destroy_reader {reader:?}");
    if !reader.is_null() {
        // SAFETY: made by `create_context_reader`, destroyed once.
        drop(unsafe { Box::from_raw(reader.cast::<Content>()) });
    }
}

pub static CONTENT_ACCESS: sys::ARAContentAccessControllerInterface =
    sys::ARAContentAccessControllerInterface {
        struct_size: std::mem::size_of::<sys::ARAContentAccessControllerInterface>(),
        is_musical_context_content_available: Some(context_available),
        get_musical_context_content_grade: Some(context_grade),
        create_musical_context_content_reader: Some(create_context_reader),
        is_audio_source_content_available: Some(source_available),
        get_audio_source_content_grade: Some(source_grade),
        create_audio_source_content_reader: Some(create_source_reader),
        get_content_reader_event_count: Some(reader_count),
        get_content_reader_data_for_event: Some(reader_event),
        destroy_content_reader: Some(destroy_reader),
    };

// ---- model updates ---------------------------------------------------------

unsafe extern "C" fn analysis_progress(
    controller: HostRef,
    source: HostRef,
    state: sys::ARAAnalysisProgressState,
    value: f32,
) {
    trace!("analysis_progress source={source:?} state={state} value={value}");
    // SAFETY: the controller host ref is the document's `Shared`.
    if let Some(s) = unsafe { shared(controller) } {
        let v = if state == sys::ANALYSIS_PROGRESS_COMPLETED {
            1.0
        } else {
            value.clamp(0.0, 0.999)
        };
        s.set_progress(source as usize, v);
        if state == sys::ANALYSIS_PROGRESS_COMPLETED {
            s.mark_changed();
        }
    }
}

unsafe extern "C" fn content_changed(
    controller: HostRef,
    _: HostRef,
    _: *const sys::ARAContentTimeRange,
    _: sys::ARAContentUpdateFlags,
) {
    trace!("content_changed");
    // SAFETY: as above.
    if let Some(s) = unsafe { shared(controller) } {
        s.mark_changed();
    }
}

unsafe extern "C" fn document_data_changed(controller: HostRef) {
    trace!("document_data_changed");
    // SAFETY: as above.
    if let Some(s) = unsafe { shared(controller) } {
        s.mark_changed();
    }
}

pub static MODEL_UPDATE: sys::ARAModelUpdateControllerInterface =
    sys::ARAModelUpdateControllerInterface {
        struct_size: std::mem::size_of::<sys::ARAModelUpdateControllerInterface>(),
        notify_audio_source_analysis_progress: Some(analysis_progress),
        notify_audio_source_content_changed: Some(content_changed),
        notify_audio_modification_content_changed: Some(content_changed),
        notify_playback_region_content_changed: Some(content_changed),
        notify_document_data_changed: Some(document_data_changed),
    };

// ---- playback requests -----------------------------------------------------

unsafe extern "C" fn request_play(controller: HostRef) {
    trace!("request_play");
    // SAFETY: as above.
    if let Some(s) = unsafe { shared(controller) } {
        s.request(Request::Play);
    }
}

unsafe extern "C" fn request_stop(controller: HostRef) {
    trace!("request_stop");
    // SAFETY: as above.
    if let Some(s) = unsafe { shared(controller) } {
        s.request(Request::Stop);
    }
}

unsafe extern "C" fn request_locate(controller: HostRef, at: sys::ARATimePosition) {
    trace!("request_locate {at}");
    // SAFETY: as above.
    if let Some(s) = unsafe { shared(controller) } {
        if at.is_finite() {
            s.request(Request::Locate(at.max(0.0)));
        }
    }
}

unsafe extern "C" fn request_cycle(
    controller: HostRef,
    start: sys::ARATimePosition,
    len: sys::ARATimeDuration,
) {
    // SAFETY: as above.
    if let Some(s) = unsafe { shared(controller) } {
        if start.is_finite() && len.is_finite() && len > 0.0 {
            s.request(Request::Cycle(start.max(0.0), len));
        }
    }
}

unsafe extern "C" fn request_enable_cycle(controller: HostRef, on: sys::ARABool) {
    // SAFETY: as above.
    if let Some(s) = unsafe { shared(controller) } {
        s.request(Request::EnableCycle(on != sys::FALSE));
    }
}

pub static PLAYBACK: sys::ARAPlaybackControllerInterface = sys::ARAPlaybackControllerInterface {
    struct_size: std::mem::size_of::<sys::ARAPlaybackControllerInterface>(),
    request_start_playback: Some(request_play),
    request_stop_playback: Some(request_stop),
    request_set_playback_position: Some(request_locate),
    request_set_cycle_range: Some(request_cycle),
    request_enable_cycle: Some(request_enable_cycle),
};

/// The host instance a document controller is created with: every
/// controller reference is the document's `Shared`.
pub fn host_instance(shared: &Arc<Shared>) -> sys::ARADocumentControllerHostInstance {
    let r: HostRef = Arc::as_ptr(shared).cast_mut().cast();
    sys::ARADocumentControllerHostInstance {
        struct_size: std::mem::size_of::<sys::ARADocumentControllerHostInstance>(),
        audio_access_controller_host_ref: r,
        audio_access_controller_interface: &AUDIO_ACCESS,
        archiving_controller_host_ref: r,
        archiving_controller_interface: &ARCHIVING,
        content_access_controller_host_ref: r,
        content_access_controller_interface: &CONTENT_ACCESS,
        model_update_controller_host_ref: r,
        model_update_controller_interface: &MODEL_UPDATE,
        playback_controller_host_ref: r,
        playback_controller_interface: &PLAYBACK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_readers_describe_a_constant_tempo_and_the_meter() {
        let s = Arc::new(Shared::default());
        s.set_tempo(92.0, (3, 4));
        let r: HostRef = Arc::as_ptr(&s).cast_mut().cast();
        // SAFETY: host refs made here, as the plug-in would pass them.
        unsafe {
            let tempo = create_context_reader(
                r,
                std::ptr::null_mut(),
                sys::CONTENT_TYPE_TEMPO_ENTRIES,
                std::ptr::null(),
            );
            assert_eq!(reader_count(r, tempo), 2);
            let second = *reader_event(r, tempo, 1).cast::<sys::ARAContentTempoEntry>();
            assert!((second.time_position - 60.0 / 92.0).abs() < 1e-12);
            assert!(reader_event(r, tempo, 2).is_null());
            destroy_reader(r, tempo);
            let bars = create_context_reader(
                r,
                std::ptr::null_mut(),
                sys::CONTENT_TYPE_BAR_SIGNATURES,
                std::ptr::null(),
            );
            let bar = *reader_event(r, bars, 0).cast::<sys::ARAContentBarSignature>();
            assert_eq!((bar.numerator, bar.denominator), (3, 4));
            destroy_reader(r, bars);
            assert!(create_context_reader(
                r,
                std::ptr::null_mut(),
                sys::CONTENT_TYPE_NOTES,
                std::ptr::null()
            )
            .is_null());
        }
    }

    #[test]
    fn readers_read_frames_and_silence_past_the_end() {
        let audio = Audio::resident(vec![vec![0.5, 0.25, 0.125], vec![-0.5, -0.25, -0.125]]);
        let source = SourceHost {
            audio,
            channels: 2,
            frames: 3,
        };
        let src: HostRef = (&source as *const SourceHost).cast_mut().cast();
        // SAFETY: as above.
        unsafe {
            let r = create_audio_reader(std::ptr::null_mut(), src, sys::FALSE);
            let (mut l, mut rr) = ([9.0f32; 4], [9.0f32; 4]);
            let bufs = [
                l.as_mut_ptr().cast::<c_void>(),
                rr.as_mut_ptr().cast::<c_void>(),
            ];
            assert_eq!(
                read_audio_samples(std::ptr::null_mut(), r, 1, 4, bufs.as_ptr()),
                sys::TRUE
            );
            assert_eq!(l, [0.25, 0.125, 0.0, 0.0]);
            assert_eq!(rr, [-0.25, -0.125, 0.0, 0.0]);
            destroy_audio_reader(std::ptr::null_mut(), r);
            let r = create_audio_reader(std::ptr::null_mut(), src, sys::TRUE);
            let (mut l, mut rr) = ([9.0f64; 2], [9.0f64; 2]);
            let bufs = [
                l.as_mut_ptr().cast::<c_void>(),
                rr.as_mut_ptr().cast::<c_void>(),
            ];
            assert_eq!(
                read_audio_samples(std::ptr::null_mut(), r, 0, 2, bufs.as_ptr()),
                sys::TRUE
            );
            assert_eq!(l, [0.5, 0.25]);
            destroy_audio_reader(std::ptr::null_mut(), r);
        }
    }

    #[test]
    fn archives_round_trip_through_the_writer_and_reader() {
        let mut out: Vec<u8> = Vec::new();
        let w: HostRef = (&mut out as *mut Vec<u8>).cast();
        // SAFETY: as above.
        unsafe {
            assert_eq!(
                write_archive(std::ptr::null_mut(), w, 2, 2, [7u8, 8].as_ptr()),
                sys::TRUE
            );
            assert_eq!(
                write_archive(std::ptr::null_mut(), w, 0, 2, [5u8, 6].as_ptr()),
                sys::TRUE
            );
        }
        assert_eq!(out, [5, 6, 7, 8]);
        let a = ArchiveIn {
            bytes: Arc::new(out),
            id: CString::new("x").unwrap(),
        };
        let r: HostRef = (&a as *const ArchiveIn).cast_mut().cast();
        let mut buf = [0u8; 2];
        // SAFETY: as above.
        unsafe {
            assert_eq!(get_archive_size(std::ptr::null_mut(), r), 4);
            assert_eq!(
                read_archive(std::ptr::null_mut(), r, 1, 2, buf.as_mut_ptr()),
                sys::TRUE
            );
            assert_eq!(
                read_archive(std::ptr::null_mut(), r, 3, 2, buf.as_mut_ptr()),
                sys::FALSE
            );
        }
        assert_eq!(buf, [6, 7]);
    }
}
