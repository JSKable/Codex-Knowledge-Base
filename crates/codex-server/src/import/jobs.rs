//! Background imports. Every import runs on the server, so it carries on when the client
//! that started it closes, and every client sees the same list. Live progress is kept in
//! memory; each job is also saved in `import_jobs` so the list survives a restart. A job
//! that was running when the server stopped shows as "interrupted" and, for API imports,
//! can be resumed: the recorded `import_links` let the new run skip what is already done.

use crate::S;
use codex_core::{ImportJob, ImportReport};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Live {
    owner: String,
    job: ImportJob,
    saved: Instant,
}

/// How often live progress is written to the database.
const SAVE_EVERY: Duration = Duration::from_secs(5);

fn live() -> &'static Mutex<HashMap<String, Live>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Live>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with<T>(f: impl FnOnce(&mut HashMap<String, Live>) -> T) -> T {
    let mut map = live().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut map)
}

fn save(conn: &Connection, owner: &str, job: &ImportJob) {
    let data = serde_json::to_string(job).unwrap_or_default();
    let _ = conn.execute(
        "INSERT INTO import_jobs(id,user_id,space_id,data,status,started_at) VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(id) DO UPDATE SET data=excluded.data, status=excluded.status",
        params![job.id, owner, job.space_id, data, job.status, job.started_at],
    );
}

fn load(conn: &Connection, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<ImportJob> {
    let Ok(mut q) = conn.prepare(sql) else {
        return vec![];
    };
    q.query_map(args, |r| r.get::<_, String>(0))
        .map(|rows| rows.flatten().filter_map(|d| serde_json::from_str::<ImportJob>(&d).ok()).collect())
        .unwrap_or_default()
}

/// Is an API source, whose import can be continued with the same items.
pub fn is_remote(source: &str) -> bool {
    source.ends_with("-api")
}

/// Mark imports that were running when the server last stopped. Called at startup.
pub fn recover(conn: &Connection) {
    for mut job in load(conn, "SELECT data FROM import_jobs WHERE status='running'", &[]) {
        job.status = "interrupted".into();
        job.step = "Stopped when the server restarted".into();
        job.resumable = is_remote(&job.source) && !job.items.is_empty();
        let owner: String = conn.query_row("SELECT user_id FROM import_jobs WHERE id=?1", [&job.id], |r| r.get(0)).unwrap_or_default();
        save(conn, &owner, &job);
    }
}

/// Register a new running job. `job` carries what it imports (source, space, items...).
pub fn start(st: &S, owner: &str, mut job: ImportJob) -> ImportJob {
    job.id = crate::db::token()[..24].to_string();
    job.status = "running".into();
    job.step = "Starting".into();
    job.started_at = crate::db::now();
    save(&st.db(), owner, &job);
    with(|m| m.insert(job.id.clone(), Live { owner: owner.into(), job: job.clone(), saved: Instant::now() }));
    job
}

/// The running job in a space, if any: two imports into one space at once could both
/// create the same page before either records it.
pub fn running_in_space(space_id: &str) -> Option<ImportJob> {
    with(|m| m.values().find(|l| l.job.space_id == space_id && l.job.status == "running").map(|l| l.job.clone()))
}

fn update(st: Option<&S>, id: &str, f: impl FnOnce(&mut ImportJob)) {
    let snapshot = with(|m| {
        let l = m.get_mut(id)?;
        f(&mut l.job);
        let due = l.job.status != "running" || l.saved.elapsed() >= SAVE_EVERY;
        if due {
            l.saved = Instant::now();
            Some((l.owner.clone(), l.job.clone()))
        } else {
            None
        }
    });
    if let (Some(st), Some((owner, job))) = (st, snapshot) {
        save(&st.db(), &owner, &job);
    }
}

fn end(st: &S, id: &str, f: impl FnOnce(&mut ImportJob)) {
    update(Some(st), id, |j| {
        f(j);
        j.finished_at = Some(crate::db::now());
    });
    with(|m| m.remove(id));
}

pub fn step(id: &str, step: &str) {
    update(None, id, |j| j.step = step.into());
}

pub fn finish(st: &S, id: &str, report: ImportReport) {
    end(st, id, |j| {
        j.status = "done".into();
        j.step = "Done".into();
        j.report = Some(report);
        j.resumable = false;
    });
}

/// The import stopped with an error. What it wrote so far stays; an API import can be
/// resumed from there.
pub fn fail(st: &S, id: &str, error: String, report: Option<ImportReport>) {
    end(st, id, |j| {
        j.status = "failed".into();
        j.step = "Stopped".into();
        j.error = Some(error);
        j.resumable = is_remote(&j.source) && !j.items.is_empty();
        if report.is_some() {
            j.report = report;
        }
    });
}

pub fn get(st: &S, id: &str, owner: &str) -> Option<ImportJob> {
    if let Some(j) = with(|m| m.get(id).filter(|l| l.owner == owner).map(|l| l.job.clone())) {
        return Some(j);
    }
    load(&st.db(), "SELECT data FROM import_jobs WHERE id=?1 AND user_id=?2", &[&id, &owner]).pop()
}

/// The user's recent imports, newest first, with live progress for running ones.
pub fn list(st: &S, owner: &str) -> Vec<ImportJob> {
    let mut jobs = load(&st.db(), "SELECT data FROM import_jobs WHERE user_id=?1 ORDER BY started_at DESC LIMIT 25", &[&owner]);
    with(|m| {
        for j in jobs.iter_mut() {
            if let Some(l) = m.get(&j.id) {
                *j = l.job.clone();
            }
        }
    });
    jobs
}

/// A resumed job replaces the one it continues, so the list shows one entry per import.
pub fn forget(st: &S, id: &str) {
    let _ = st.db().execute("DELETE FROM import_jobs WHERE id=?1", [id]);
}

/// Callback for importers: (items read so far, title of the one just read).
pub type Progress = Arc<dyn Fn(usize, &str) + Send + Sync>;

pub fn progress_fn(st: &S, id: &str) -> Progress {
    let id = id.to_string();
    let st = st.clone();
    Arc::new(move |n, title| {
        update(Some(&st), &id, |j| {
            j.fetched = n;
            j.step = format!("Reading “{}”", title.chars().take(80).collect::<String>());
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn state() -> S {
        let dir = std::env::temp_dir().join(format!("codex-jobs-{}", crate::db::token()));
        crate::build_state(crate::Config::for_tests(dir)).unwrap()
    }

    #[test]
    fn lifecycle() {
        let st = state();
        let j = start(&st, "u1", ImportJob { source: "notion-api".into(), space_id: "s1".into(), ..Default::default() });
        assert_eq!(j.status, "running");
        assert_eq!(running_in_space("s1").map(|r| r.id), Some(j.id.clone()));
        progress_fn(&st, &j.id)(3, "Roadmap");
        let now = get(&st, &j.id, "u1").unwrap();
        assert_eq!((now.fetched, now.step.as_str()), (3, "Reading “Roadmap”"));
        assert!(get(&st, &j.id, "someone-else").is_none());
        finish(&st, &j.id, ImportReport { pages: 3, ..Default::default() });
        assert!(running_in_space("s1").is_none());
        let done = get(&st, &j.id, "u1").unwrap();
        assert_eq!(done.status, "done");
        assert_eq!(done.report.unwrap().pages, 3);

        let f = start(
            &st,
            "u1",
            ImportJob {
                source: "notion-api".into(),
                space_id: "s2".into(),
                items: vec![codex_core::RemoteItem { id: "x".into(), ..Default::default() }],
                ..Default::default()
            },
        );
        fail(&st, &f.id, "boom".into(), None);
        let failed = get(&st, &f.id, "u1").unwrap();
        assert_eq!(failed.error.as_deref(), Some("boom"));
        assert!(failed.resumable);
        assert_eq!(list(&st, "u1").len(), 2);
    }

    #[test]
    fn restart_marks_interrupted() {
        let st = state();
        let j = start(
            &st,
            "u1",
            ImportJob {
                source: "notion-api".into(),
                space_id: "s3".into(),
                items: vec![codex_core::RemoteItem { id: "x".into(), ..Default::default() }],
                ..Default::default()
            },
        );
        with(|m| m.remove(&j.id)); // as if the process ended
        recover(&st.db());
        let after = get(&st, &j.id, "u1").unwrap();
        assert_eq!(after.status, "interrupted");
        assert!(after.resumable);
    }
}
