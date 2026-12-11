//! In-memory registry of background imports. Jobs live for an hour after they finish;
//! a server restart forgets them (the import itself is one transaction, so a restart
//! mid-import leaves nothing half-written).

use codex_core::{ImportJob, ImportReport};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Entry {
    owner: String,
    job: ImportJob,
    finished: Option<Instant>,
}

const KEEP: Duration = Duration::from_secs(3600);

fn jobs() -> &'static Mutex<HashMap<String, Entry>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with<T>(f: impl FnOnce(&mut HashMap<String, Entry>) -> T) -> T {
    let mut map = jobs().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, e| e.finished.map(|t| t.elapsed() < KEEP).unwrap_or(true));
    f(&mut map)
}

pub fn start(owner: &str) -> ImportJob {
    let job = ImportJob {
        id: crate::db::token()[..24].to_string(),
        status: "running".into(),
        step: "Starting".into(),
        started_at: crate::db::now(),
        ..Default::default()
    };
    with(|m| m.insert(job.id.clone(), Entry { owner: owner.into(), job: job.clone(), finished: None }));
    job
}

fn update(id: &str, f: impl FnOnce(&mut Entry)) {
    with(|m| {
        if let Some(e) = m.get_mut(id) {
            f(e)
        }
    });
}

pub fn step(id: &str, step: &str) {
    update(id, |e| e.job.step = step.into());
}

pub fn finish(id: &str, report: ImportReport) {
    update(id, |e| {
        e.job.status = "done".into();
        e.job.step = "Done".into();
        e.job.report = Some(report);
        e.finished = Some(Instant::now());
    });
}

pub fn fail(id: &str, error: String) {
    update(id, |e| {
        e.job.status = "failed".into();
        e.job.error = Some(error);
        e.finished = Some(Instant::now());
    });
}

pub fn get(id: &str, owner: &str) -> Option<ImportJob> {
    with(|m| m.get(id).filter(|e| e.owner == owner).map(|e| e.job.clone()))
}

/// Callback for importers: (items read so far, title of the one just read).
pub type Progress = Arc<dyn Fn(usize, &str) + Send + Sync>;

pub fn progress_fn(id: &str) -> Progress {
    let id = id.to_string();
    Arc::new(move |n, title| {
        update(&id, |e| {
            e.job.fetched = n;
            e.job.step = format!("Reading “{}”", title.chars().take(80).collect::<String>());
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle() {
        let j = start("u1");
        assert_eq!(j.status, "running");
        progress_fn(&j.id)(3, "Roadmap");
        let now = get(&j.id, "u1").unwrap();
        assert_eq!((now.fetched, now.step.as_str()), (3, "Reading “Roadmap”"));
        assert!(get(&j.id, "someone-else").is_none());
        finish(&j.id, ImportReport { pages: 3, ..Default::default() });
        let done = get(&j.id, "u1").unwrap();
        assert_eq!(done.status, "done");
        assert_eq!(done.report.unwrap().pages, 3);
        let f = start("u1");
        fail(&f.id, "boom".into());
        assert_eq!(get(&f.id, "u1").unwrap().error.as_deref(), Some("boom"));
    }
}
