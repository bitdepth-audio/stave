//! Audio takes, from the studio's side: starting one, putting a finished
//! one on the timeline, and what happens to one that does not end by Stop.
//!
//! A take that cannot go on (a failed write, a disk about to fill; see
//! `bitdepth_engine`'s `record.rs`) is ended at once, from the disk
//! thread's notice rather than the window's next frame: recording stops
//! being claimed, what was written goes on the timeline as a take of that
//! length, and `take_notice` says why until it is dismissed.
//!
//! While a take is being written the project folder holds a note of it
//! (`recording/marker.rs`). A project opened with one there was recording
//! when Bloom crashed or was killed: its files are repaired to their real
//! length and placed as the note says.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::{lock, Shared, Studio};
use crate::media;
use crate::prefs::IoSetup;
use crate::recording::{marker, stop};
use crate::rig::{Finished, Rig};
use crate::session::{Clip, Kind, Track};

impl Studio {
    /// Start the audio take: its files, and the note that it is being
    /// written. When the take stops on its own, `st` is halted.
    pub(super) fn begin_take(
        &mut self,
        st: &Shared,
        dir: &Path,
        tracks: &[Track],
        io: &IoSetup,
    ) -> Result<(), String> {
        let shared = st.clone();
        // Called on the disk thread, which ending the take waits for: the
        // halt runs on a thread of its own.
        let on_stop = Box::new(move || {
            let spawned = std::thread::Builder::new()
                .name("bitdepth-take-stopped".into())
                .spawn(move || take_stopped(&shared));
            if let Err(e) = spawned {
                eprintln!("could not end the stopped take: {e}");
            }
        });
        let start = self.transport.start;
        let rig = self.rig()?;
        let ids = rig.begin_take(dir, tracks, io, on_stop)?;
        let (files, late) = rig.take_files().unwrap_or_default();
        let note = marker::Marker {
            start,
            late,
            files: files
                .iter()
                .map(|(track, file)| marker::File {
                    track: *track,
                    file: file.clone(),
                })
                .collect(),
        };
        if let Err(e) = marker::write(dir, &note) {
            // Without the note a crash would orphan the take: do not start.
            let _ = rig.end_take();
            for f in &note.files {
                let _ = std::fs::remove_file(dir.join(&f.file));
            }
            return Err(format!("could not start recording: {e}"));
        }
        self.rec_tracks = ids;
        Ok(())
    }

    /// End the running take (the transport is already stopped): each
    /// recorded track gets a clip where recording began, as long as what
    /// was written.
    pub(super) fn finish_take(&mut self) {
        let Some(rig) = self.rig.as_mut() else { return };
        // Let the stop reach the audio thread before the files close.
        let period = rig.status().buffer_frames as f64 / rig.status().sample_rate.max(1.0);
        std::thread::sleep(Duration::from_secs_f64(period * 4.0));
        match rig.end_take() {
            Ok(Finished {
                files,
                late,
                dropped,
                stopped,
                unfinished,
            }) => {
                self.checkpoint("Record", None);
                let start = self.transport.start;
                let mut kept: f64 = 0.0;
                for (id, file) in files {
                    // A take that stopped before a track's first frame left it an empty file.
                    let empty = stopped.is_some()
                        && media::load(&self.dir, &file).is_ok_and(|m| m.seconds <= 0.0);
                    if empty {
                        let _ = std::fs::remove_file(self.dir.join(&file));
                    } else {
                        kept = kept.max(self.add_take(id, file, late, start));
                    }
                }
                marker::clear(&self.dir);
                if dropped > 0 && stopped.is_none() {
                    self.error = Some(format!("{dropped} samples were lost: the disk fell behind"));
                }
                if let Some(e) = unfinished.first() {
                    self.error = Some(format!("could not finish the take's file {e}"));
                }
                if let Some(why) = &stopped {
                    eprintln!("recording stopped: {why:?}");
                    self.take_notice = Some(stop::message(why, kept));
                }
            }
            Err(e) => {
                // The disk thread died: its files are as it left them, to
                // be repaired and placed like a crashed run's.
                self.error = Some(e);
                self.adopt_interrupted_take();
            }
        }
        self.rec_tracks.clear();
        self.save();
        self.rebuild();
    }

    /// A recorded file becomes a clip at `start` (beats) on track `id`,
    /// skipping the first `late` seconds: the audio lines up with what was
    /// played against. Returns the file's length, seconds (0 if it could
    /// not be placed).
    fn add_take(&mut self, id: u32, file: String, late: f64, start: f64) -> f64 {
        let Some(ti) = self.tracks.iter().position(|t| t.id == id) else {
            return 0.0;
        };
        let m = match media::load(&self.dir, &file) {
            Ok(m) => m,
            Err(e) => {
                self.error = Some(e);
                return 0.0;
            }
        };
        self.next_clip += 1;
        let n = self.tracks[ti].clips.len() + 1;
        let seconds = m.seconds;
        let clip = Clip {
            id: self.next_clip,
            name: format!("Take {n}"),
            file: file.clone(),
            start,
            offset: late.clamp(0.0, m.seconds),
            length: (m.seconds - late).max(0.0),
            fade_in: 0.0,
            fade_out: 0.0,
            notes: Default::default(),
            expression: Vec::new(),
            transpose: 0,
            detune: 0,
        };
        Arc::make_mut(&mut self.media).insert(file, m);
        self.place(ti, clip);
        seconds
    }

    /// A take the last run of this project never finished (Bloom crashed,
    /// was killed, or lost its disk thread): repair each file to its real
    /// length and put it on the timeline where it was being recorded.
    pub(super) fn adopt_interrupted_take(&mut self) {
        let Some(note) = marker::read(&self.dir) else {
            return;
        };
        let mut kept: f64 = 0.0;
        let mut step = false;
        for f in &note.files {
            let placed = self
                .tracks
                .iter()
                .flat_map(|t| &t.clips)
                .any(|c| c.file == f.file);
            let path = self.dir.join(&f.file);
            if placed || !path.is_file() {
                continue;
            }
            match bitdepth_engine::repair_take(&path) {
                Ok(0) => {
                    let _ = std::fs::remove_file(&path);
                }
                Ok(_) => {
                    if !std::mem::replace(&mut step, true) {
                        self.checkpoint("Recover recording", None);
                    }
                    // The session chosen may not have the track (it was
                    // added after the last save): the take gets one.
                    let audio = |t: &Track| t.id == f.track && t.kind == Kind::Audio;
                    let track = if self.tracks.iter().any(audio) {
                        f.track
                    } else {
                        self.add(Kind::Audio)
                    };
                    kept = kept.max(self.add_take(track, f.file.clone(), note.late, note.start));
                }
                Err(e) => {
                    self.error = Some(format!("could not recover the recording {}: {e}", f.file));
                    // The note stays, so the next open tries again.
                    return;
                }
            }
        }
        marker::clear(&self.dir);
        if kept > 0.0 {
            self.take_notice = Some(format!(
                "Bloom closed while recording: the {} it had recorded were recovered onto the timeline.",
                stop::length(kept)
            ));
            self.save();
            self.rebuild();
        }
    }
}

/// The running take stopped on its own: end it now (unless Stop already did).
fn take_stopped(st: &Shared) {
    let mut s = lock(st);
    if s.rig.as_ref().is_some_and(Rig::take_stopped) {
        s.halt();
    }
}

/// Put away the notice about a take that stopped or was recovered.
pub fn dismiss_take_notice(st: &Shared) {
    let mut s = lock(st);
    if s.take_notice.take().is_some() {
        s.notify();
    }
}
