//! A take that cannot go on, through the studio: the disk fills mid-take
//! and recording stops being claimed at once, with what was written on the
//! timeline and the cause standing in the state; a recording is refused when
//! the disk has no room for one; and a take a crash interrupted is recovered
//! when its project opens. No audio device is opened: the engine is driven
//! a block at a time.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use bitdepth_engine::TakeSink;

use super::*;
use crate::media::file::Layout;
use crate::recording::marker;
use crate::recording::space::Budget;

/// A file on a disk with room for `room` more sample bytes (see the
/// engine's `record_failure` test).
struct FullDisk {
    file: File,
    room: u64,
}

impl Write for FullDisk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.file.stream_position()? < 44 {
            return self.file.write(buf);
        }
        if self.room == 0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let n = (buf.len() as u64).min(self.room) as usize;
        self.room -= n as u64;
        self.file.write(&buf[..n])
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for FullDisk {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

impl TakeSink for FullDisk {
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}

/// A studio in a fresh project folder with one armed audio track (id 1),
/// an engine without a stream and one pretended input; its disk reports
/// `free` bytes.
fn studio(name: &str, free: u64) -> (Shared, PathBuf) {
    let dir = crate::projects::scratch(name);
    let mut s = Studio::empty(dir.clone());
    let mut rig = Rig::without_stream().unwrap();
    rig.pretend_inputs(1);
    rig.take_env.free = Arc::new(move |_| Some(free));
    s.attach(rig);
    assert_eq!(s.add(Kind::Audio), 1);
    assert!(s.session.tracks[0].arm);
    (Arc::new(Mutex::new(s)), dir)
}

/// Run the engine for `blocks` blocks of 128 frames, as the device would.
fn pump(st: &Shared, blocks: usize) {
    let mut engine = lock(st).rig.as_mut().unwrap().lend().unwrap();
    let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
    for _ in 0..blocks {
        engine.process(&[], &mut [&mut left, &mut right], 128);
    }
    lock(st).rig.as_mut().unwrap().restore(engine);
}

fn wait_until(what: &str, done: impl Fn() -> bool) -> Duration {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    start.elapsed()
}

fn take_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("take-"))
        .collect();
    names.sort();
    names
}

#[test]
fn a_full_disk_ends_the_take_at_once_and_keeps_what_was_recorded() {
    let (st, dir) = studio("take-disk-full", 100 << 30);
    // The disk takes 6000 mono frames (and two bytes of the next) and is full.
    lock(&st).rig.as_mut().unwrap().take_env.open = Some(Arc::new(|path: &Path| {
        Ok(Box::new(FullDisk {
            file: File::create(path)?,
            room: 6000 * 4 + 2,
        }) as Box<dyn TakeSink>)
    }));
    start_record(&st).unwrap();
    let s = snapshot(&st);
    assert_eq!(
        (s.activity.as_str(), s.rec_tracks.clone()),
        ("recording", vec![1])
    );
    assert!(dir.join(marker::FILE).is_file(), "the take is noted");
    // A take keeps every input frame: the engine may not smear over a
    // late block while it records (see `bitdepth_engine::degrade`).
    let smears = |st: &Shared| {
        let state: serde_json::Value = serde_json::from_str(&crate::api::state_json(st)).unwrap();
        state["device"]["degrade"]["smear_allowed"].clone()
    };
    assert_eq!(smears(&st), false);
    // 40 blocks (5120 frames) fit: still recording.
    pump(&st, 40);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(snapshot(&st).activity.as_str(), "recording");
    // The next 40 do not. Nobody presses Stop and no window polls.
    pump(&st, 40);
    let took = wait_until("recording to stop being claimed", || {
        snapshot(&st).activity.as_str().is_empty()
    });
    assert!(
        took < Duration::from_secs(1),
        "known within a second ({took:?})"
    );
    // Its files close off the studio lock, as Stop's do; then the take
    // is on the timeline.
    wait_until("the take to be placed", || {
        snapshot(&st).rec_tracks.is_empty()
    });

    let s = snapshot(&st);
    assert!(s.rec_tracks.is_empty());
    let notice = s
        .take_notice
        .clone()
        .expect("the cause stands in the state");
    assert_eq!(
        notice,
        "recording stopped: the disk is full. The 0.1 s recorded until then are kept, on the timeline. Free up disk space before recording again."
    );
    let state: serde_json::Value = serde_json::from_str(&crate::api::state_json(&st)).unwrap();
    assert_eq!(state["busy"], "");
    assert_eq!(state["error"], notice.as_str());
    assert_eq!(state["recording_notice"], notice.as_str());
    assert_eq!(state["recording_tracks"], serde_json::json!([]));
    assert_eq!(state["device"]["degrade"]["level"], "normal");
    assert_eq!(
        smears(&st),
        true,
        "allowed again once the take is off the graph"
    );
    // What was written is a valid file of exactly the whole frames that
    // fit, on the timeline like any take.
    let clip = s.tracks[0].clips[0].clone();
    assert_eq!(s.tracks[0].clips.len(), 1);
    let layout = Layout::open(&dir.join(&clip.file)).unwrap();
    assert_eq!(
        (
            layout.header.frames,
            layout.channels(),
            layout.header.format.rate
        ),
        (6000, 1, 48_000)
    );
    assert_eq!(
        std::fs::metadata(dir.join(&clip.file)).unwrap().len(),
        44 + 6000 * 4
    );
    assert_eq!(clip.start, 0.0);
    assert_eq!(clip.offset + clip.length, 6000.0 / 48_000.0);
    assert!(!dir.join(marker::FILE).exists(), "the take is finished");
    // It stands through later polls, edits and playback, until dismissed.
    poll(&st);
    start_play(&st).unwrap();
    stop(&st);
    assert_eq!(snapshot(&st).take_notice.as_deref(), Some(notice.as_str()));
    assert_eq!(undo(&st), Some("Record"));
    dismiss_take_notice(&st);
    assert_eq!(snapshot(&st).take_notice, None);
}

#[test]
fn a_take_stops_cleanly_when_the_disk_is_about_to_fill() {
    let (st, dir) = studio("take-low-space", 100 << 30);
    // Something else fills the disk while the take runs.
    let floor = Budget::of(48_000, 1).floor();
    lock(&st).rig.as_mut().unwrap().take_env.free = {
        let started = Instant::now();
        Arc::new(move |_| {
            Some(if started.elapsed() < Duration::from_millis(500) {
                100 << 30
            } else {
                floor - 1
            })
        })
    };
    start_record(&st).unwrap();
    pump(&st, 40);
    wait_until("the take to stop and be placed", || {
        let s = snapshot(&st);
        s.activity.as_str().is_empty() && s.rec_tracks.is_empty()
    });
    let s = snapshot(&st);
    let notice = s.take_notice.unwrap();
    assert!(
        notice.starts_with(
            "recording stopped: the disk is almost full (267 MB left). The 0.1 s recorded"
        ),
        "{notice}"
    );
    let clip = &s.tracks[0].clips[0];
    let frames = Layout::open(&dir.join(&clip.file)).unwrap().header.frames;
    assert!((4096..=5120).contains(&frames), "{frames}");
}

#[test]
fn a_recording_is_refused_when_the_disk_has_no_room_for_it() {
    // One mono track at 48 kHz needs 256 MB + 11 minutes of 192 kB/s to start.
    let need = Budget::of(48_000, 1).start_minimum();
    assert_eq!(need, (256 << 20) + 660 * 192_000);
    let (st, dir) = studio("take-refused", need - 1);
    let e = start_record(&st).unwrap_err();
    assert!(
        e.starts_with("not enough disk space to record: 377 MB free, and recording this track here needs at least 377 MB"),
        "{e}"
    );
    let s = snapshot(&st);
    assert_eq!(s.activity.as_str(), "");
    assert!(s.rec_tracks.is_empty());
    assert!(take_files(&dir).is_empty(), "no file was made");
    assert!(!dir.join(marker::FILE).exists());
    assert!(!lock(&st).rig.as_ref().unwrap().recording());
    // With exactly enough, it starts.
    lock(&st).rig.as_mut().unwrap().take_env.free = Arc::new(move |_| Some(need));
    start_record(&st).unwrap();
    assert_eq!(snapshot(&st).activity.as_str(), "recording");
    stop(&st);
}

#[test]
fn a_take_interrupted_by_a_crash_is_recovered_when_its_project_opens() {
    let (st, dir) = studio("take-crashed", 100 << 30);
    set_start(&st, 8.0);
    let start = snapshot(&st).transport.start;
    start_record(&st).unwrap();
    pump(&st, 50);
    let take = dir.join("take-001-0.wav");
    wait_until("the samples to land", || {
        std::fs::metadata(&take).is_ok_and(|m| m.len() > 44 + 6000 * 4)
    });
    std::thread::sleep(Duration::from_millis(50));
    let frames = (std::fs::metadata(&take).unwrap().len() - 44) / 4;
    // The process dies here: what is on disk is all there is. The copy in
    // another folder is that disk; its header is the old failure's, saying
    // the file is empty, and its last frame is torn.
    let crashed = crate::projects::scratch("take-crashed-reopened");
    std::fs::copy(dir.join(marker::FILE), crashed.join(marker::FILE)).unwrap();
    std::fs::copy(&take, crashed.join("take-001-0.wav")).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(crashed.join("take-001-0.wav"))
        .unwrap();
    f.seek(SeekFrom::Start(40)).unwrap();
    f.write_all(&0u32.to_le_bytes()).unwrap();
    f.seek(SeekFrom::End(0)).unwrap();
    f.write_all(&[9, 9]).unwrap();
    drop(f);
    stop(&st);

    // The next run opens the project as it was last saved: one audio track.
    let mut s = Studio::empty(crashed.clone());
    s.add(Kind::Audio);
    s.adopt_interrupted_take();
    let clip = s.session.tracks[0].clips[0].clone();
    assert_eq!((clip.file.as_str(), clip.start), ("take-001-0.wav", start));
    assert_eq!(clip.offset + clip.length, frames as f64 / 48_000.0);
    let layout = Layout::open(&crashed.join(&clip.file)).unwrap();
    assert_eq!(layout.header.frames, frames);
    assert_eq!(
        s.notices.get(notice::Domain::Recording).map(|n| n.text.as_str()),
        Some("Bloom closed while recording: the 0.1 s it had recorded were recovered onto the timeline.")
    );
    assert!(!crashed.join(marker::FILE).exists());
    // Opening it again finds nothing more to do.
    s.adopt_interrupted_take();
    assert_eq!(s.session.tracks[0].clips.len(), 1);
}
