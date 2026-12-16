//! Display data only. Audio playback reads the original PCM independently.
use super::{Media, HOP};
use eframe::egui;
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};

const GROUP: usize = 16;

pub struct Peaks {
    // The first level has the absolute maximum of every HOP audio frames.
    levels: Vec<Vec<f32>>,
}

impl Peaks {
    pub(crate) fn build(media: &Media, cancel: &AtomicBool) -> Option<Self> {
        let frames = media.audio.frames() as usize;
        let mut peaks = Vec::with_capacity(frames.div_ceil(HOP));
        // A piece at a time from the file: the samples are not in memory.
        let mut piece = vec![vec![0.0f32; HOP * 256]; media.audio.channels()];
        for base in (0..frames).step_by(HOP * 256) {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut outs: Vec<&mut [f32]> = piece.iter_mut().map(|c| c.as_mut_slice()).collect();
            media.audio.read(base as u64, &mut outs).ok()?;
            for from in (base..(base + HOP * 256).min(frames)).step_by(HOP) {
                let to = (from + HOP).min(frames);
                let peak = piece
                    .iter()
                    .flat_map(|ch| &ch[from - base..to - base])
                    .copied()
                    .map(f32::abs)
                    .fold(0.0, f32::max);
                peaks.push(peak);
            }
        }
        Some(Self::new(peaks))
    }

    pub(crate) fn new(peaks: Vec<f32>) -> Self {
        let mut levels = vec![peaks];
        while levels.last().unwrap().len() >= GROUP {
            let next = levels
                .last()
                .unwrap()
                .chunks(GROUP)
                .map(|s| s.iter().copied().fold(0.0, f32::max))
                .collect();
            levels.push(next);
        }
        Self { levels }
    }

    pub fn base(&self) -> &[f32] {
        &self.levels[0]
    }

    /// Exact maximum of an arbitrary subrange, including short transient peaks.
    pub fn max(&self, range: Range<usize>) -> f32 {
        let (mut a, mut b) = (range.start, range.end);
        let mut peak = 0.0f32;
        for level in &self.levels {
            while a < b && a % GROUP != 0 {
                peak = peak.max(level[a]);
                a += 1;
            }
            while a < b && b % GROUP != 0 {
                b -= 1;
                peak = peak.max(level[b]);
            }
            if a == b {
                break;
            }
            a /= GROUP;
            b /= GROUP;
        }
        peak
    }
}

struct Job {
    media: Arc<Media>,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
}

/// One background scan at a time. Each frame supplies fresh demand instead
/// of queueing a history of viewports when the user scrolls or opens a project.
#[derive(Default)]
pub struct WaveWorker {
    job: Option<Job>,
    next: Option<(bool, Arc<Media>)>,
}

impl WaveWorker {
    pub fn want(&mut self, media: &Arc<Media>, visible: bool) {
        if media.peaks.get().is_some() {
            return;
        }
        let keep = self
            .job
            .as_ref()
            .is_some_and(|j| Arc::ptr_eq(media, &j.media));
        if self
            .next
            .as_ref()
            .is_none_or(|(v, _)| (visible && !v) || (visible == *v && keep))
        {
            self.next = Some((visible, Arc::clone(media)));
        }
    }

    pub fn update(&mut self, ctx: &egui::Context) {
        let next = self.next.take();
        if let Some(job) = &self.job {
            if !job.done.load(Ordering::Acquire) && !job.thread.is_finished() {
                if next
                    .as_ref()
                    .is_none_or(|(_, m)| !Arc::ptr_eq(m, &job.media))
                {
                    job.cancel.store(true, Ordering::Relaxed);
                }
                return;
            }
            self.job = None;
        }
        let Some((_, media)) = next.filter(|(_, m)| m.peaks.get().is_none()) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let (ctx, target, token, finished) =
            (ctx.clone(), media.clone(), cancel.clone(), done.clone());
        if let Ok(thread) = thread::Builder::new()
            .name("bitdepth-waveform".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                // SAFETY: this applies background priority only to the current display worker.
                unsafe {
                    libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
                }
                if let Some(peaks) = Peaks::build(&target, &token) {
                    let _ = target.peaks.set(peaks);
                }
                finished.store(true, Ordering::Release);
                ctx.request_repaint();
            })
        {
            self.job = Some(Job {
                media,
                cancel,
                done,
                thread,
            });
        }
    }
}

impl Drop for WaveWorker {
    fn drop(&mut self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_media_precedes_lookahead_and_old_projects_do_not_share_peaks() {
        let old = super::super::from_channels(vec![vec![0.125; 519]], 48_000);
        let new = super::super::from_channels(vec![vec![0.75; 519]], 48_000);
        let mut work = WaveWorker::default();
        work.want(&old, false);
        work.want(&new, true);
        work.want(&old, false);
        assert!(Arc::ptr_eq(&work.next.as_ref().unwrap().1, &new));
        assert!(Peaks::build(&old, &AtomicBool::new(true)).is_none());
        work.update(&egui::Context::default());
        work.job.take().unwrap().thread.join().unwrap();
        assert_eq!(new.peaks.get().unwrap().base(), &[0.75; 3]);
        assert!(old.peaks.get().is_none());
    }

    #[test]
    fn hierarchy_matches_exact_range_maximum() {
        let values: Vec<f32> = (0..3907).map(|x| ((x * 91) % 193) as f32).collect();
        let peaks = Peaks::new(values.clone());
        for a in (0..values.len()).step_by(7) {
            for b in (a..=values.len()).step_by(37) {
                assert_eq!(
                    peaks.max(a..b),
                    values[a..b].iter().copied().fold(0.0, f32::max)
                );
            }
        }
    }
}
