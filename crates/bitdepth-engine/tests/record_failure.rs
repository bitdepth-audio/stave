//! A take that cannot go on: the disk thread stops it at once, says why,
//! and leaves every file a valid WAV of what was written. And a take file a
//! kill left behind is readable, and repaired to its full length.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bitdepth_engine::{
    repair_take, ring, DiskWriter, SpaceGuard, TakeFile, TakeOptions, TakeSink, TakeStop,
};

const RATE: u32 = 48_000;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bitdepth-record-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A file on a disk with room for `room` more sample bytes: it takes what
/// fits of a write, then refuses with "no space left", as a full disk does.
/// The header (already allocated) can still be rewritten.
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

/// The header's (channels, rate, data bytes) and the file's length.
fn wav(path: &Path) -> (u16, u32, u64, u64) {
    let mut b = Vec::new();
    File::open(path).unwrap().read_to_end(&mut b).unwrap();
    assert_eq!((&b[0..4], &b[8..16]), (&b"RIFF"[..], &b"WAVEfmt "[..]));
    assert_eq!(&b[36..40], b"data");
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    assert_eq!(u32_at(4), 36 + u32_at(40), "the RIFF size follows the data");
    (
        u16::from_le_bytes([b[22], b[23]]),
        u32_at(24),
        u64::from(u32_at(40)),
        b.len() as u64,
    )
}

fn samples(path: &Path) -> Vec<f32> {
    let mut b = Vec::new();
    File::open(path).unwrap().read_to_end(&mut b).unwrap();
    b[44..]
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect()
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

#[test]
fn a_failed_write_stops_the_take_at_once_and_keeps_what_was_written() {
    let dir = scratch("full");
    let (bad, good) = (dir.join("bad.wav"), dir.join("good.wav"));
    // The stereo file's disk fills after 1000 frames and 3 bytes of the next.
    let room = 1000 * 8 + 3;
    let (mut tx_bad, rx_bad) = ring::ring::<f32>(1 << 16);
    let (mut tx_good, rx_good) = ring::ring::<f32>(1 << 16);
    let told = Arc::new(AtomicBool::new(false));
    let tell = told.clone();
    let failing = bad.clone();
    let writer = DiskWriter::start_with(
        vec![
            TakeFile {
                path: good.clone(),
                channels: 1,
                ring: rx_good,
            },
            TakeFile {
                path: bad.clone(),
                channels: 2,
                ring: rx_bad,
            },
        ],
        RATE,
        TakeOptions {
            open: Some(Box::new(move |path: &Path| {
                let file = File::create(path)?;
                Ok(if path == failing {
                    Box::new(FullDisk { file, room }) as Box<dyn TakeSink>
                } else {
                    Box::new(file)
                })
            })),
            on_stop: Some(Box::new(move || tell.store(true, Relaxed))),
            ..TakeOptions::default()
        },
    )
    .unwrap();
    assert!(!writer.stopped());
    // 900 frames fit; the next 900 do not.
    for burst in 0..2 {
        for i in 0..900 {
            let x = (burst * 900 + i) as f32;
            tx_good.push(x).unwrap();
            tx_bad.push(x).unwrap();
            tx_bad.push(-x).unwrap();
        }
        if burst == 0 {
            std::thread::sleep(Duration::from_millis(50));
            assert!(!writer.stopped(), "the first 900 frames fit");
        }
    }
    let took = wait_until("the writer to give up", || writer.stopped());
    assert!(
        took < Duration::from_secs(1),
        "the failure is known within a second ({took:?})"
    );
    assert!(told.load(Relaxed), "on_stop ran");
    // The audio thread's side stays as it was: pushes never block, and once
    // nobody drains the ring they are refused (and counted as dropped).
    let refused = (0..(1 << 17)).filter(|_| tx_bad.push(0.0).is_err()).count();
    assert!(refused > 0);

    let end = writer.finish().unwrap();
    let why = end.stopped.expect("the take stopped on its own");
    assert!(why.disk_full(), "{why:?}");
    assert!(matches!(&why, TakeStop::Write { path, .. } if *path == bad));
    assert!(end.unfinished.is_empty(), "{:?}", end.unfinished);
    let frames = |p: &Path| end.files.iter().find(|f| f.0 == p).unwrap().1;
    // The torn frame is cut off; the header and the file agree.
    assert_eq!(frames(&bad), 1000);
    assert_eq!(wav(&bad), (2, RATE, 8000, 44 + 8000));
    let kept = samples(&bad);
    assert_eq!(
        (kept[0], kept[1], kept[1998], kept[1999]),
        (0.0, -0.0, 999.0, -999.0)
    );
    // The other file of the take is finished too, with what it had.
    let n = frames(&good);
    assert!((900..=1800).contains(&n), "{n}");
    assert_eq!(wav(&good), (1, RATE, n * 4, 44 + n * 4));
}

#[test]
fn a_take_stops_before_the_disk_is_exhausted() {
    let dir = scratch("low");
    let path = dir.join("take.wav");
    let (mut tx, rx) = ring::ring::<f32>(1 << 16);
    // The disk has 10 MB, then (as something else fills it) 1 MB.
    let free = Arc::new(AtomicU64::new(10 << 20));
    let reading = free.clone();
    let writer = DiskWriter::start_with(
        vec![TakeFile {
            path: path.clone(),
            channels: 1,
            ring: rx,
        }],
        RATE,
        TakeOptions {
            space: Some(SpaceGuard {
                free: Box::new(move || Some(reading.load(Relaxed))),
                floor: 2 << 20,
            }),
            ..TakeOptions::default()
        },
    )
    .unwrap();
    for i in 0..500 {
        tx.push(i as f32).unwrap();
    }
    std::thread::sleep(Duration::from_millis(1300));
    assert!(!writer.stopped(), "10 MB free is above the 2 MB floor");
    free.store(1 << 20, Relaxed);
    let took = wait_until("the writer to stop", || writer.stopped());
    assert!(took < Duration::from_millis(1500), "{took:?}");
    let end = writer.finish().unwrap();
    assert!(matches!(end.stopped, Some(TakeStop::LowSpace { free }) if free == 1 << 20));
    assert_eq!(end.files, vec![(path.clone(), 500)]);
    assert_eq!(wav(&path), (1, RATE, 2000, 2044));
}

#[test]
fn a_file_that_cannot_be_made_refuses_the_take() {
    let dir = scratch("refused");
    let (_tx, rx) = ring::ring::<f32>(16);
    let r = DiskWriter::start(
        vec![TakeFile {
            path: dir.join("no-such-folder").join("take.wav"),
            channels: 1,
            ring: rx,
        }],
        RATE,
    );
    assert!(r.is_err());
}

#[test]
fn a_running_take_is_a_valid_file_and_a_killed_one_is_repaired_to_its_length() {
    let dir = scratch("killed");
    let path = dir.join("take.wav");
    let (mut tx, rx) = ring::ring::<f32>(1 << 16);
    let writer = DiskWriter::start(
        vec![TakeFile {
            path: path.clone(),
            channels: 2,
            ring: rx,
        }],
        RATE,
    )
    .unwrap();
    // Before a sample arrives the file is already a valid, empty WAV.
    assert_eq!(wav(&path), (2, RATE, 0, 44));
    for i in 0..2000 {
        tx.push(i as f32).unwrap();
    }
    // A checkpoint later, with the take still running, the header covers them.
    wait_until("a header checkpoint", || {
        std::fs::metadata(&path).unwrap().len() == 44 + 8000 && wav(&path).2 == 8000
    });
    // More arrives and the process is killed before the next checkpoint: a
    // copy of the file as it stands (plus a torn frame) is what is left.
    for i in 0..600 {
        tx.push(i as f32).unwrap();
    }
    wait_until("the samples to land", || {
        std::fs::metadata(&path).unwrap().len() == 44 + 8000 + 2400
    });
    let killed = dir.join("killed.wav");
    std::fs::copy(&path, &killed).unwrap();
    let mut torn = std::fs::OpenOptions::new()
        .append(true)
        .open(&killed)
        .unwrap();
    torn.write_all(&[1, 2, 3, 4, 5]).unwrap();
    drop(torn);
    // Valid as left: it reads as the frames of the last checkpoint.
    assert!([8000, 10400].contains(&wav(&killed).2));
    assert_eq!(repair_take(&killed).unwrap(), 1300);
    assert_eq!(wav(&killed), (2, RATE, 10400, 44 + 10400));
    assert_eq!(
        repair_take(&killed).unwrap(),
        1300,
        "repairing twice changes nothing"
    );
    // The old failure: a header that says the file is empty.
    let mut zero = std::fs::OpenOptions::new()
        .write(true)
        .open(&killed)
        .unwrap();
    zero.seek(SeekFrom::Start(4)).unwrap();
    zero.write_all(&36u32.to_le_bytes()).unwrap();
    zero.seek(SeekFrom::Start(40)).unwrap();
    zero.write_all(&0u32.to_le_bytes()).unwrap();
    drop(zero);
    assert_eq!(repair_take(&killed).unwrap(), 1300);
    assert_eq!(wav(&killed), (2, RATE, 10400, 44 + 10400));

    let end = writer.finish().unwrap();
    assert!(end.stopped.is_none());
    assert_eq!(end.files, vec![(path.clone(), 1300)]);
    // Some other file is left alone.
    let other = dir.join("other.wav");
    std::fs::write(
        &other,
        b"RIFF\0\0\0\0WAVEjunk and more than forty-four bytes of it....",
    )
    .unwrap();
    assert!(repair_take(&other).is_err());
}
