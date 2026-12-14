//! Backups. All workspace data lives in one SQLite file (`codex.db`) plus uploaded media
//! under `regions/<region>/media/`.
//!
//! - **Snapshots**: a consistent copy of the database, taken with `VACUUM INTO` from a
//!   separate read connection, so it never blocks people who are editing. Snapshots are
//!   taken on a schedule (`CODEX_BACKUP_HOURS`, default 24, 0 turns it off), keep the
//!   newest `CODEX_BACKUP_KEEP` (default 14), and can be taken on demand by an admin.
//! - **Full backup**: a zip of a fresh snapshot plus every media file, with restore
//!   instructions inside. It is everything needed to rebuild the workspace elsewhere.

use crate::{common::*, db, S};
use axum::{
    extract::{Path, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use codex_core::{BackupFile, BackupStatus};
use std::{
    io::Write,
    path::{Path as FsPath, PathBuf},
};
use tower::ServiceExt;

const PREFIX: &str = "codex-";

pub fn backup_dir(st: &S) -> PathBuf {
    st.cfg.data_dir.join("backups")
}

fn stamp() -> String {
    let secs = db::now() / 1000;
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// UTC calendar date/time from Unix seconds (Howard Hinnant's days-from-civil, inverted).
fn civil(secs: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Write a consistent copy of the live database to `dest` without holding the main
/// connection: a second connection reads a snapshot while writers carry on (WAL mode).
pub fn snapshot_to(st: &S, dest: &FsPath) -> Result<(), AppError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(io_err)?;
    }
    let _ = std::fs::remove_file(dest);
    let src = rusqlite::Connection::open_with_flags(
        st.cfg.data_dir.join("codex.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    src.busy_timeout(std::time::Duration::from_secs(30))?;
    src.execute("VACUUM INTO ?1", [dest.to_string_lossy()])?;
    Ok(())
}

/// Take a named snapshot in the backups folder, then prune old ones.
pub fn take_snapshot(st: &S) -> Result<BackupFile, AppError> {
    let dir = backup_dir(st);
    let name = format!("{PREFIX}{}.db", stamp());
    let path = dir.join(&name);
    // write under a temporary name so a half-written file is never listed
    let tmp = dir.join(format!(".{name}.partial"));
    snapshot_to(st, &tmp)?;
    std::fs::rename(&tmp, &path).map_err(io_err)?;
    prune(st, keep_count());
    list(st)?.into_iter().find(|b| b.name == name).ok_or_else(|| server_err("snapshot vanished"))
}

fn keep_count() -> usize {
    std::env::var("CODEX_BACKUP_KEEP").ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(14)
}

fn interval_hours() -> u64 {
    std::env::var("CODEX_BACKUP_HOURS").ok().and_then(|v| v.parse().ok()).unwrap_or(24)
}

/// Snapshots in the backups folder, newest first.
pub fn list(st: &S) -> Result<Vec<BackupFile>, AppError> {
    let dir = backup_dir(st);
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(out) };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !valid_name(&name) {
            continue;
        }
        let Ok(meta) = e.metadata() else { continue };
        let created_at = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        out.push(BackupFile { name, size: meta.len() as i64, created_at });
    }
    out.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(out)
}

fn prune(st: &S, keep: usize) {
    if let Ok(all) = list(st) {
        for old in all.into_iter().skip(keep) {
            let _ = std::fs::remove_file(backup_dir(st).join(&old.name));
        }
    }
}

/// Only plain snapshot file names: no paths, no hidden or partial files.
fn valid_name(name: &str) -> bool {
    name.starts_with(PREFIX)
        && name.ends_with(".db")
        && name.len() < 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && !name.contains("..")
}

/// Background task: take a snapshot every `CODEX_BACKUP_HOURS` hours (first one shortly
/// after start-up if the newest snapshot is older than the interval).
pub fn start_scheduler(st: S) {
    let hours = interval_hours();
    if hours == 0 {
        tracing::info!("scheduled backups are off (CODEX_BACKUP_HOURS=0)");
        return;
    }
    let every = std::time::Duration::from_secs(hours * 3600);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        loop {
            let newest = list(&st).ok().and_then(|l| l.first().map(|b| b.created_at)).unwrap_or(0);
            let due = db::now() - newest >= every.as_millis() as i64 - 60_000;
            if due {
                let st2 = st.clone();
                match tokio::task::spawn_blocking(move || take_snapshot(&st2)).await {
                    Ok(Ok(b)) => tracing::info!("backup written: {} ({} bytes)", b.name, b.size),
                    Ok(Err(e)) => tracing::error!("scheduled backup failed: {}", e.1),
                    Err(e) => tracing::error!("scheduled backup failed: {e}"),
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3600).min(every)).await;
        }
    });
}

/// Build the full-backup zip at `dest`: a fresh database snapshot, every media file, and
/// a README with restore steps.
pub fn write_full_backup(st: &S, dest: &FsPath) -> Result<(), AppError> {
    let work = backup_dir(st).join(".work");
    std::fs::create_dir_all(&work).map_err(io_err)?;
    let snap = work.join(format!("snapshot-{}.db", db::uid()));
    snapshot_to(st, &snap)?;
    let result = (|| -> Result<(), AppError> {
        let file = std::fs::File::create(dest).map_err(io_err)?;
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(true);
        zip.start_file("README.txt", stored).map_err(zip_err)?;
        zip.write_all(RESTORE_README.as_bytes()).map_err(io_err)?;
        zip.start_file("codex.db", stored).map_err(zip_err)?;
        std::io::copy(&mut std::fs::File::open(&snap).map_err(io_err)?, &mut zip).map_err(io_err)?;
        let regions = st.cfg.data_dir.join("regions");
        add_dir(&mut zip, &regions, "regions", stored)?;
        zip.finish().map_err(zip_err)?.flush().map_err(io_err)?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&snap);
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

fn add_dir<W: Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    dir: &FsPath,
    prefix: &str,
    opts: zip::write::SimpleFileOptions,
) -> Result<(), AppError> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(()) };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = format!("{prefix}/{}", e.file_name().to_string_lossy());
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            add_dir(zip, &e.path(), &name, opts)?;
        } else if ft.is_file() {
            zip.start_file(name, opts).map_err(zip_err)?;
            std::io::copy(&mut std::fs::File::open(e.path()).map_err(io_err)?, zip).map_err(io_err)?;
        }
    }
    Ok(())
}

const RESTORE_README: &str = "Codex full backup
=================

codex.db   the complete workspace database (pages, history, comments, databases,
           users, settings, audit log)
regions/   uploaded files (images, videos, attachments)

To restore on a Codex server:
1. Stop the server.
2. In its data directory (CODEX_DATA_DIR, default ./data), move the existing codex.db,
   codex.db-wal and codex.db-shm out of the way.
3. Copy codex.db and the regions/ folder from this backup into the data directory.
4. Start the server.

In the desktop app the data directory is the app's data folder (on macOS
~/Library/Application Support/app.codex.desktop, on Windows
%APPDATA%\\app.codex.desktop, on Linux ~/.local/share/app.codex.desktop).
";

fn io_err(e: std::io::Error) -> AppError {
    server_err(&format!("backup failed: {e}"))
}

fn zip_err(e: zip::result::ZipError) -> AppError {
    server_err(&format!("backup failed: {e}"))
}

fn server_err(msg: &str) -> AppError {
    AppError(StatusCode::INTERNAL_SERVER_ERROR, msg.to_string())
}

// ---------------------------------------------------------------- HTTP

pub async fn list_backups(State(st): State<S>, a: Auth) -> R<BackupStatus> {
    require_admin(&a)?;
    let folder = std::path::absolute(backup_dir(&st)).unwrap_or_else(|_| backup_dir(&st));
    Ok(Json(BackupStatus {
        folder: folder.to_string_lossy().to_string(),
        every_hours: interval_hours(),
        keep: keep_count(),
        files: list(&st)?,
    }))
}

pub async fn create_backup(State(st): State<S>, a: Auth) -> R<BackupFile> {
    require_admin(&a)?;
    let st2 = st.clone();
    let b = tokio::task::spawn_blocking(move || take_snapshot(&st2)).await.map_err(|e| server_err(&e.to_string()))??;
    audit(&st.db(), &a.user.id, "backup.create", &b.name, &b.size.to_string(), &a.ip);
    Ok(Json(b))
}

/// Download one snapshot. Accepts `?token=` so a plain link can start the download.
pub async fn download_backup(State(st): State<S>, a: Auth, Path(name): Path<String>, req: Request) -> Result<Response, AppError> {
    require_admin(&a)?;
    if !valid_name(&name) {
        return Err(AppError(StatusCode::NOT_FOUND, "No such backup".into()));
    }
    let path = backup_dir(&st).join(&name);
    if !path.is_file() {
        return Err(AppError(StatusCode::NOT_FOUND, "No such backup".into()));
    }
    audit(&st.db(), &a.user.id, "backup.download", &name, "", &a.ip);
    serve_download(&path, &name, "application/vnd.sqlite3", req).await
}

/// Build and download a full backup (database + files) as a zip.
pub async fn full_backup(State(st): State<S>, a: Auth, req: Request) -> Result<Response, AppError> {
    require_admin(&a)?;
    let dir = backup_dir(&st).join(".work");
    std::fs::create_dir_all(&dir).map_err(io_err)?;
    let name = format!("codex-full-backup-{}.zip", stamp());
    let path = dir.join(format!("{}-{name}", db::uid()));
    let (st2, p2) = (st.clone(), path.clone());
    tokio::task::spawn_blocking(move || write_full_backup(&st2, &p2)).await.map_err(|e| server_err(&e.to_string()))??;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    audit(&st.db(), &a.user.id, "backup.export", &name, &size.to_string(), &a.ip);
    let res = serve_download(&path, &name, "application/zip", req).await;
    // the response body has opened the file; on Unix it can be unlinked now and is freed
    // once sent. Elsewhere, leftovers in .work are cleaned at the next export.
    #[cfg(unix)]
    let _ = std::fs::remove_file(&path);
    clean_work(&dir, &path);
    res
}

fn clean_work(dir: &FsPath, keep: &FsPath) {
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).map(|t| t < cutoff).unwrap_or(false);
            if old && e.path() != keep {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

async fn serve_download(path: &FsPath, name: &str, mime: &str, req: Request) -> Result<Response, AppError> {
    let mime = mime.parse().unwrap_or(mime_guess::mime::APPLICATION_OCTET_STREAM);
    let mut res = tower_http::services::ServeFile::new_with_mime(path, &mime)
        .oneshot(req)
        .await
        .map_err(|e| server_err(&e.to_string()))?
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> (S, PathBuf) {
        let dir = std::env::temp_dir().join(format!("codex-backup-test-{}", db::uid()));
        let st = crate::build_state(crate::Config::for_tests(dir.clone())).unwrap();
        (st, dir)
    }

    #[test]
    fn civil_time_matches_known_dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(civil(1_796_730_787), (2026, 12, 8, 11, 53, 7));
    }

    #[test]
    fn snapshot_is_a_complete_readable_copy() {
        let (st, dir) = state();
        st.db()
            .execute("INSERT INTO spaces(id,key,name,created_at) VALUES('s','S','Backed up',0)", [])
            .unwrap();
        let b = take_snapshot(&st).unwrap();
        assert!(b.size > 0);
        let copy = rusqlite::Connection::open(backup_dir(&st).join(&b.name)).unwrap();
        let name: String = copy.query_row("SELECT name FROM spaces WHERE id='s'", [], |r| r.get(0)).unwrap();
        assert_eq!(name, "Backed up");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_snapshots_are_pruned_newest_kept() {
        let (st, dir) = state();
        let bd = backup_dir(&st);
        std::fs::create_dir_all(&bd).unwrap();
        for n in ["codex-20260101-000000.db", "codex-20260102-000000.db", "codex-20260103-000000.db"] {
            std::fs::write(bd.join(n), b"x").unwrap();
        }
        std::fs::write(bd.join(".codex-20260104-000000.db.partial"), b"x").unwrap();
        prune(&st, 2);
        let names: Vec<String> = list(&st).unwrap().into_iter().map(|b| b.name).collect();
        assert_eq!(names, ["codex-20260103-000000.db", "codex-20260102-000000.db"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_snapshot_names_are_accepted() {
        assert!(valid_name("codex-20260101-000000.db"));
        for bad in ["../codex.db", "codex.db", "codex-x/../../etc.db", ".codex-1.db.partial", "codex-1.zip", "codex-..db"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn full_backup_contains_database_media_and_readme() {
        let (st, dir) = state();
        let media = st.cfg.data_dir.join("regions").join("us").join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("abc"), b"video bytes").unwrap();
        let dest = dir.join("full.zip");
        write_full_backup(&st, &dest).unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&dest).unwrap()).unwrap();
        let names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().to_string()).collect();
        assert!(names.contains(&"README.txt".to_string()));
        assert!(names.contains(&"codex.db".to_string()));
        assert!(names.contains(&"regions/us/media/abc".to_string()), "{names:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
