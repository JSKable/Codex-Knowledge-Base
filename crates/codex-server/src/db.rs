use rusqlite::{params, Connection, OptionalExtension};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn uid() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..16].to_string()
}

pub fn token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

const SCHEMA: &str = r#"
PRAGMA journal_mode=WAL;
PRAGMA foreign_keys=ON;

CREATE TABLE IF NOT EXISTS users (
  id TEXT PRIMARY KEY, email TEXT UNIQUE NOT NULL, name TEXT NOT NULL, handle TEXT UNIQUE NOT NULL,
  password_hash TEXT NOT NULL DEFAULT '', role TEXT NOT NULL DEFAULT 'member', color TEXT NOT NULL,
  ring TEXT NOT NULL DEFAULT 'stable', disabled INTEGER NOT NULL DEFAULT 0, external_id TEXT,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
  token TEXT PRIMARY KEY, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name TEXT, kind TEXT NOT NULL DEFAULT 'session', created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS spaces (
  id TEXT PRIMARY KEY, key TEXT UNIQUE NOT NULL, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
  icon TEXT NOT NULL DEFAULT '📘', region TEXT NOT NULL DEFAULT 'us', default_role TEXT NOT NULL DEFAULT 'editor',
  archived INTEGER NOT NULL DEFAULT 0, created_by TEXT, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS space_members (
  space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  role TEXT NOT NULL, PRIMARY KEY (space_id, user_id)
);
CREATE TABLE IF NOT EXISTS pages (
  id TEXT PRIMARY KEY, space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE, parent_id TEXT,
  title TEXT NOT NULL, icon TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL DEFAULT 'page', status TEXT NOT NULL DEFAULT 'draft',
  pos REAL NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0, archived_at INTEGER NOT NULL DEFAULT 0,
  created_by TEXT NOT NULL, created_at INTEGER NOT NULL, updated_by TEXT NOT NULL, updated_at INTEGER NOT NULL,
  version INTEGER NOT NULL DEFAULT 0, published_at INTEGER NOT NULL DEFAULT 0, props TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS pages_space ON pages(space_id, parent_id);
CREATE TABLE IF NOT EXISTS blocks (
  id TEXT PRIMARY KEY, page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, pos REAL NOT NULL,
  kind TEXT NOT NULL, text TEXT NOT NULL DEFAULT '', props TEXT NOT NULL DEFAULT '{}', ts INTEGER NOT NULL,
  updated_by TEXT NOT NULL DEFAULT '', deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS blocks_page ON blocks(page_id);
CREATE TABLE IF NOT EXISTS page_versions (
  id TEXT PRIMARY KEY, page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, version INTEGER NOT NULL,
  title TEXT NOT NULL, snapshot TEXT NOT NULL, message TEXT NOT NULL DEFAULT '', created_by TEXT NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS labels (page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, label TEXT NOT NULL, PRIMARY KEY(page_id, label));
CREATE TABLE IF NOT EXISTS stars (user_id TEXT NOT NULL, page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, at INTEGER NOT NULL, PRIMARY KEY(user_id, page_id));
CREATE TABLE IF NOT EXISTS page_restrictions (
  page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, user_id TEXT NOT NULL, can_edit INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(page_id, user_id)
);
CREATE TABLE IF NOT EXISTS comments (
  id TEXT PRIMARY KEY, page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, parent_id TEXT, block_id TEXT,
  quote TEXT NOT NULL DEFAULT '', body TEXT NOT NULL, author_id TEXT NOT NULL, created_at INTEGER NOT NULL,
  resolved INTEGER NOT NULL DEFAULT 0, assignee_id TEXT, due TEXT, done INTEGER NOT NULL DEFAULT 0, attachments TEXT NOT NULL DEFAULT '[]'
);
CREATE TABLE IF NOT EXISTS reactions (
  comment_id TEXT NOT NULL REFERENCES comments(id) ON DELETE CASCADE, user_id TEXT NOT NULL, emoji TEXT NOT NULL,
  PRIMARY KEY(comment_id, user_id, emoji)
);
CREATE TABLE IF NOT EXISTS wb_elements (
  id TEXT PRIMARY KEY, page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, kind TEXT NOT NULL,
  x REAL NOT NULL, y REAL NOT NULL, w REAL NOT NULL, h REAL NOT NULL, text TEXT NOT NULL DEFAULT '', color TEXT NOT NULL DEFAULT '',
  props TEXT NOT NULL DEFAULT '{}', z REAL NOT NULL DEFAULT 0, ts INTEGER NOT NULL, deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS wb_page ON wb_elements(page_id);
CREATE TABLE IF NOT EXISTS db_props (
  id TEXT PRIMARY KEY, db_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, name TEXT NOT NULL, kind TEXT NOT NULL,
  options TEXT NOT NULL DEFAULT '{}', pos REAL NOT NULL, restricted INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS db_rows (
  id TEXT PRIMARY KEY, db_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, vals TEXT NOT NULL DEFAULT '{}',
  pos REAL NOT NULL, created_by TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS rows_db ON db_rows(db_id);
CREATE TABLE IF NOT EXISTS media (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, mime TEXT NOT NULL, size INTEGER NOT NULL, path TEXT NOT NULL,
  region TEXT NOT NULL, uploaded_by TEXT NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS views (page_id TEXT NOT NULL, user_id TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS views_page ON views(page_id, at);
CREATE TABLE IF NOT EXISTS edits (page_id TEXT NOT NULL, user_id TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS edits_page ON edits(page_id, at);
CREATE TABLE IF NOT EXISTS share_links (
  token TEXT PRIMARY KEY, page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE, created_by TEXT NOT NULL,
  created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL DEFAULT 0, include_children INTEGER NOT NULL DEFAULT 0, views INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS announcements (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, body TEXT NOT NULL, severity TEXT NOT NULL DEFAULT 'info',
  author_id TEXT NOT NULL, created_at INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS notifications (
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL DEFAULT '',
  link TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, read INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS notif_user ON notifications(user_id, created_at);
CREATE TABLE IF NOT EXISTS rules (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, trigger TEXT NOT NULL,
  conditions TEXT NOT NULL DEFAULT '[]', actions TEXT NOT NULL DEFAULT '[]', source_text TEXT NOT NULL DEFAULT '',
  created_by TEXT NOT NULL, created_at INTEGER NOT NULL, last_run INTEGER NOT NULL DEFAULT 0, run_count INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS rule_runs (
  id TEXT PRIMARY KEY, rule_id TEXT NOT NULL, at INTEGER NOT NULL, affected INTEGER NOT NULL, status TEXT NOT NULL, detail TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS audit_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL, target TEXT NOT NULL,
  detail TEXT NOT NULL, ip TEXT NOT NULL, prev_hash TEXT NOT NULL, hash TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS glossary (id TEXT PRIMARY KEY, term TEXT NOT NULL, definition TEXT NOT NULL, aliases TEXT NOT NULL DEFAULT '[]');
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS elevations (
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, page_id TEXT NOT NULL, justification TEXT NOT NULL, granted_at INTEGER NOT NULL, expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS integrations (id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL, url TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS task_links (
  id TEXT PRIMARY KEY, page_id TEXT NOT NULL, quote TEXT NOT NULL, title TEXT NOT NULL, integration TEXT NOT NULL,
  external_url TEXT NOT NULL, status TEXT NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS vectors (page_id TEXT PRIMARY KEY, vec BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS oidc_states (state TEXT PRIMARY KEY, created_at INTEGER NOT NULL);
-- Which Codex page each imported page/database/row came from, so an import can resume
-- and a re-run never creates duplicates. complete: its content is written; subtree: all
-- of its subpages are imported too.
CREATE TABLE IF NOT EXISTS import_links (
  source TEXT NOT NULL, external_id TEXT NOT NULL, space_id TEXT NOT NULL, page_id TEXT NOT NULL, kind TEXT NOT NULL,
  complete INTEGER NOT NULL DEFAULT 0, subtree INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL,
  PRIMARY KEY(source, external_id, space_id)
);
CREATE INDEX IF NOT EXISTS import_links_page ON import_links(page_id);
-- Imports run in the background on the server; this is their history for the status list.
CREATE TABLE IF NOT EXISTS import_jobs (
  id TEXT PRIMARY KEY, user_id TEXT NOT NULL, space_id TEXT NOT NULL, data TEXT NOT NULL,
  status TEXT NOT NULL, started_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS import_jobs_space ON import_jobs(space_id, started_at);
CREATE VIRTUAL TABLE IF NOT EXISTS search_idx USING fts5(page_id UNINDEXED, source UNINDEXED, title, body, tokenize='porter unicode61');
"#;

pub fn open(path: &std::path::Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(SCHEMA)?;
    migrate(&conn)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(conn)
}

pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0)).optional().ok().flatten()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) {
    let _ = conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    );
}

pub fn json_col<T: serde::de::DeserializeOwned + Default>(s: String) -> T {
    serde_json::from_str(&s).unwrap_or_default()
}

/// Tables and columns added after the first release: created when missing, so existing
/// databases upgrade in place.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let had_samples: bool = conn.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='sample_content'")?.exists([])?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sample_content (kind TEXT NOT NULL, id TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS oauth_clients (
           id TEXT PRIMARY KEY, name TEXT NOT NULL, uri TEXT NOT NULL DEFAULT '', redirect_uris TEXT NOT NULL,
           kind TEXT NOT NULL, created_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS oauth_codes (
           code_hash TEXT PRIMARY KEY, client_id TEXT NOT NULL, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           redirect_uri TEXT NOT NULL, challenge TEXT NOT NULL, scope TEXT NOT NULL, resource TEXT NOT NULL, expires_at INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS oauth_tokens (
           id TEXT PRIMARY KEY, access_hash TEXT NOT NULL UNIQUE, refresh_hash TEXT NOT NULL UNIQUE,
           client_id TEXT NOT NULL, client_name TEXT NOT NULL, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           scope TEXT NOT NULL, resource TEXT NOT NULL, access_expires INTEGER NOT NULL, refresh_expires INTEGER NOT NULL,
           created_at INTEGER NOT NULL, last_used_at INTEGER NOT NULL DEFAULT 0);",
    )?;
    if !had_samples {
        // Workspaces seeded before this table existed: the demo spaces and pages are the
        // ones made in the first moments, before anyone signed up.
        conn.execute_batch(
            "INSERT OR IGNORE INTO sample_content (kind, id)
               SELECT 'space', id FROM spaces WHERE key IN ('ENG','PROD','PPL')
                 AND created_at <= (SELECT MIN(created_at) FROM spaces) + 10000;
             INSERT OR IGNORE INTO sample_content (kind, id)
               SELECT 'page', p.id FROM pages p WHERE p.space_id IN (SELECT id FROM sample_content WHERE kind='space')
                 AND p.created_at <= (SELECT MIN(created_at) FROM spaces) + 10000
;",
        )?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS watches (
           page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           PRIMARY KEY (page_id, user_id));
         CREATE TABLE IF NOT EXISTS access_requests (
           id TEXT PRIMARY KEY, page_id TEXT NOT NULL REFERENCES pages(id) ON DELETE CASCADE,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           message TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'pending');
         CREATE TABLE IF NOT EXISTS user_prefs (
           user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
           digest TEXT NOT NULL DEFAULT 'off', email_mentions INTEGER NOT NULL DEFAULT 0, last_digest_at INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS ai_feedback (
           id TEXT PRIMARY KEY, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           question TEXT NOT NULL, answer TEXT NOT NULL, provider TEXT NOT NULL DEFAULT '',
           helpful INTEGER NOT NULL, created_at INTEGER NOT NULL);",
    )?;
    let add_column = |table: &str, column: &str, def: &str| -> rusqlite::Result<()> {
        let exists: bool = conn
            .prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name=?1"))?
            .exists([column])?;
        if !exists {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {def}"))?;
        }
        Ok(())
    };
    add_column("comments", "resolved_by", "TEXT")?;
    add_column("comments", "resolved_at", "INTEGER NOT NULL DEFAULT 0")?;
    Ok(())
}
