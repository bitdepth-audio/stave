//! The development jobs of this run of Bloom, newest last, and which
//! finished builds have been loaded.

use std::path::PathBuf;
use std::sync::Arc;

use super::job::{Job, Kind, Status, Step};

/// Finished jobs kept for the window and the API; older ones go.
const KEEP: usize = 50;

#[derive(Default)]
pub struct Desk {
    jobs: Vec<Arc<Job>>,
    next: u32,
    /// Finished builds already handed to the studio to load.
    loaded: Vec<u32>,
}

impl Desk {
    /// Start a job, unless one of the same kind for the same insert runs.
    pub fn start(
        &mut self,
        kind: Kind,
        title: String,
        uid: Option<u32>,
        steps: Vec<Step>,
    ) -> Result<Arc<Job>, String> {
        if let Some(j) = self
            .jobs
            .iter()
            .find(|j| j.kind == kind && j.uid == uid && j.running())
        {
            return Err(format!("{} is already running (job {})", j.title, j.id));
        }
        self.next += 1;
        let job = Job::start(self.next, kind, title, uid, steps);
        self.jobs.push(job.clone());
        let finished = self.jobs.iter().filter(|j| !j.running()).count();
        if finished > KEEP {
            let mut extra = finished - KEEP;
            self.jobs.retain(|j| {
                let drop = extra > 0 && !j.running();
                extra -= usize::from(drop);
                !drop
            });
        }
        Ok(job)
    }

    /// Every job, newest first.
    pub fn jobs(&self) -> Vec<Arc<Job>> {
        self.jobs.iter().rev().cloned().collect()
    }

    pub fn job(&self, id: u32) -> Option<Arc<Job>> {
        self.jobs.iter().find(|j| j.id == id).cloned()
    }

    /// Builds that finished since the last call: (insert uid, the bundle to load).
    pub fn take_finished_builds(&mut self) -> Vec<(u32, PathBuf)> {
        let mut out = Vec::new();
        for j in self.jobs.iter().filter(|j| j.kind == Kind::Build) {
            if self.loaded.contains(&j.id) {
                continue;
            }
            match j.status() {
                Status::Running => continue,
                Status::Done => {
                    let loaded = j
                        .result()
                        .and_then(|r| r["loaded"].as_str().map(PathBuf::from));
                    if let (Some(uid), Some(bundle)) = (j.uid, loaded) {
                        out.push((uid, bundle));
                    }
                }
                Status::Failed(_) | Status::Cancelled => {}
            }
            self.loaded.push(j.id);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_finished_build_is_handed_over_once() {
        let mut d = Desk::default();
        let build = |uid| -> Vec<Step> {
            vec![Step::Do(Box::new(move |j: &Job| {
                j.set_result(serde_json::json!({ "loaded": format!("/x/B~{uid}.vst3") }));
                Ok(())
            }))]
        };
        let a = d.start(Kind::Build, "a".into(), Some(7), build(7)).unwrap();
        let t = Instant::now();
        while a.running() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            d.take_finished_builds(),
            vec![(7, PathBuf::from("/x/B~7.vst3"))]
        );
        assert_eq!(d.take_finished_builds(), vec![]);
    }

    #[test]
    #[cfg(unix)] // its steps run sleep
    fn one_job_of_a_kind_per_insert_at_a_time() {
        let mut d = Desk::default();
        let wait = || {
            vec![Step::Run(super::super::job::Run::new(
                "sleep",
                &["5"],
                std::env::temp_dir(),
            ))]
        };
        let first = d.start(Kind::Bench, "x".into(), Some(1), wait()).unwrap();
        assert!(d.start(Kind::Bench, "x".into(), Some(1), wait()).is_err());
        let other = d
            .start(Kind::Validate, "x".into(), Some(1), wait())
            .unwrap();
        first.cancel();
        other.cancel();
    }
}
