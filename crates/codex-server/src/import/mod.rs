//! Importing pages from other knowledge-base platforms.
//!
//! Every platform plugs in as an [`Importer`]: it turns the uploaded bytes into a
//! platform-neutral [`ImportTree`] (pages, databases, files and the links between them).
//! [`write_tree`] then writes any tree into a space the same way, so adding a platform
//! only means writing a parser. Notion's "Markdown & CSV" export is the first one.
//!
//! Platforms with an API (Notion again, as "notion-api") work the same way but in two
//! steps: list what the token can see, then fetch the chosen items into an `ImportTree`.

pub mod archive;
pub mod jobs;
pub mod markdown;
pub mod notion;
pub mod notion_api;
pub mod sink;

use crate::{api_pages, common::*, db, search, S};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    Json,
};
use codex_core::{ImportJob, ImportReport, ImportSource, RemoteImportReq, RemoteItem, RemoteListReq, ResumeImportReq, User};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Link target prefix used inside an [`ImportTree`] for references to another node or
/// file of the same import. [`write_tree`] rewrites them to real page/media ids.
pub const LINK_PREFIX: &str = "codex-import:";

/// A platform that pages can be imported from.
pub trait Importer: Send + Sync {
    fn info(&self) -> ImportSource;
    /// Parse an upload. `file_name` is the uploaded file's name (it may be empty).
    fn parse(&self, file_name: &str, bytes: &[u8]) -> Result<ImportTree, String>;
}

/// All available file importers. Add new platforms here.
pub fn registry() -> Vec<Box<dyn Importer>> {
    vec![Box::new(notion::NotionImporter)]
}

/// Importers that connect to a platform's API with a token (see `remote_list`/`remote_run`).
pub fn remote_sources() -> Vec<ImportSource> {
    vec![notion_api::info()]
}

pub fn find(id: &str) -> Option<Box<dyn Importer>> {
    registry().into_iter().find(|i| i.info().id == id)
}

// ------------------------------------------------------------------ neutral model

#[derive(Debug, Default)]
pub struct ImportTree {
    pub roots: Vec<Node>,
    /// File key -> file. Only files referenced by blocks are stored.
    pub files: HashMap<String, ImportFile>,
    /// Extra keys that should resolve to an existing node key (e.g. a database row page
    /// that was folded into its database).
    pub aliases: HashMap<String, String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct Node {
    /// Unique key inside the import (e.g. the path in the archive).
    pub key: String,
    pub title: String,
    pub icon: String,
    pub content: Content,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone)]
pub enum Content {
    Page(Vec<ImportBlock>),
    Database(Table),
}

impl Default for Content {
    fn default() -> Self {
        Content::Page(vec![])
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Table {
    /// Column names; the first column is the row title.
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// Codex property type per column when the source knows it ("" or missing = infer).
    pub kinds: Vec<String>,
}

/// A block in Codex terms (see `codex_core::Block`). `text` is inline HTML whose links may
/// point at `codex-import:<key>`; `file` names an [`ImportFile`] for image/file blocks.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ImportBlock {
    pub kind: String,
    pub text: String,
    pub props: Value,
    pub file: Option<String>,
}

impl ImportBlock {
    pub fn new(kind: &str, text: impl Into<String>) -> Self {
        ImportBlock { kind: kind.into(), text: text.into(), props: json!({}), file: None }
    }
    pub fn with_props(mut self, props: Value) -> Self {
        self.props = props;
        self
    }
}

#[derive(Debug, Clone)]
pub struct ImportFile {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

// ------------------------------------------------------------------ HTTP

pub async fn sources(_a: Auth) -> R<Vec<ImportSource>> {
    let mut list: Vec<ImportSource> = registry().iter().map(|i| i.info()).collect();
    list.extend(remote_sources());
    Ok(Json(list))
}

/// List the pages and databases a token can see.
pub async fn remote_list(State(st): State<S>, _a: Auth, Path(source): Path<String>, Json(r): Json<RemoteListReq>) -> R<Vec<RemoteItem>> {
    let token = r.token.trim().to_string();
    if token.is_empty() {
        return Err(bad("Paste your API token first"));
    }
    match source.as_str() {
        "notion-api" => Ok(Json(notion_api::list(&st.http, &token).await.map_err(bad)?)),
        _ => Err(bad("Unknown import source")),
    }
}

/// Start importing the chosen items through the platform's API. This returns at once with
/// a job to poll (`GET /api/import/jobs/{id}`): the import runs on the server, so it keeps
/// going if the client closes, and it can take many minutes (Notion allows about three
/// requests a second).
pub async fn remote_run(
    State(st): State<S>,
    a: Auth,
    Path(source): Path<String>,
    Json(r): Json<RemoteImportReq>,
) -> R<ImportJob> {
    let parent = r.parent_id.clone().filter(|p| !p.is_empty());
    launch_remote(
        st, a, source, r.token, r.space_id, parent, r.items, r.publish, r.refresh,
    )
    .map(Json)
}

/// Continue an API import that stopped (an error, or the server restarted). Pages that are
/// already imported are skipped; the token is asked for again because it is never stored.
pub async fn job_resume(
    State(st): State<S>,
    a: Auth,
    Path(id): Path<String>,
    Json(r): Json<ResumeImportReq>,
) -> R<ImportJob> {
    let old = jobs::get(&st, &id, &a.user.id).ok_or_else(not_found)?;
    if old.status == "running" {
        return Err(bad("This import is still running"));
    }
    if !old.resumable {
        return Err(bad(
            "This import can't be resumed. Start a new import instead.",
        ));
    }
    let job = launch_remote(
        st.clone(),
        a,
        old.source.clone(),
        r.token,
        old.space_id.clone(),
        old.parent_id.clone(),
        old.items.clone(),
        old.publish,
        old.refresh,
    )?;
    jobs::forget(&st, &id);
    Ok(Json(job))
}

#[allow(clippy::too_many_arguments)]
fn launch_remote(
    st: S,
    a: Auth,
    source: String,
    token: String,
    space_id: String,
    parent: Option<String>,
    items: Vec<RemoteItem>,
    publish: bool,
    refresh: bool,
) -> Result<ImportJob, AppError> {
    {
        let conn = st.db();
        check_target(&conn, &a.user, &space_id, parent.as_deref())?;
    }
    if items.is_empty() {
        return Err(bad("Choose at least one page to import"));
    }
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err(bad("Paste your API token first"));
    }
    let name = match source.as_str() {
        "notion-api" => notion_api::info().name,
        _ => return Err(bad("Unknown import source")),
    };
    busy(&space_id)?;
    let label = summary(items.iter().map(|i| i.title.as_str()));
    let job = jobs::start(
        &st,
        &a.user.id,
        ImportJob {
            source: source.clone(),
            source_name: name.clone(),
            space_id: space_id.clone(),
            parent_id: parent.clone(),
            label,
            items: items.clone(),
            publish,
            refresh,
            ..Default::default()
        },
    );
    let job_id = job.id.clone();
    tokio::spawn(async move {
        let progress = jobs::progress_fn(&st, &job_id);
        let sink = sink::Sink::new(
            st.clone(),
            a.user.clone(),
            space_id.clone(),
            &source,
            name,
            publish,
        );
        match notion_api::import(sink, &st.http, &token, &items, parent, Some(progress), refresh).await {
            Ok(report) => {
                record_audit(&st, &a, &source, &space_id, &report);
                jobs::finish(&st, &job_id, report);
            }
            Err((e, report)) => jobs::fail(&st, &job_id, e, Some(report)),
        }
    });
    Ok(job)
}

/// One import at a time per space.
fn busy(space_id: &str) -> Result<(), AppError> {
    match jobs::running_in_space(space_id) {
        Some(j) => Err(bad(format!(
            "Another import into this space is still running ({}). Wait for it to finish, then try again.",
            j.label
        ))),
        None => Ok(()),
    }
}

fn summary<'a>(titles: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = titles
        .map(|t| if t.is_empty() { "Untitled" } else { t })
        .collect();
    match all.len() {
        0 => String::new(),
        1..=3 => all.join(", "),
        n => format!("{}, and {} more", all[..2].join(", "), n - 2),
    }
}

fn record_audit(st: &S, a: &Auth, source: &str, space_id: &str, report: &ImportReport) {
    let conn = st.db();
    let mut what = format!(
        "{} pages, {} databases, {} files",
        report.pages, report.databases, report.files
    );
    if report.skipped > 0 {
        what.push_str(&format!(", {} already imported", report.skipped));
    }
    audit(
        &conn,
        &a.user.id,
        &format!("import.{source}"),
        space_id,
        &what,
        &a.ip,
    );
}

/// Poll an import. Only the user who started it can see it.
pub async fn job_status(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<ImportJob> {
    jobs::get(&st, &id, &a.user.id)
        .map(Json)
        .ok_or_else(not_found)
}

/// The user's recent imports, from any client.
pub async fn job_list(State(st): State<S>, a: Auth) -> R<Vec<ImportJob>> {
    Ok(Json(jobs::list(&st, &a.user.id)))
}

#[derive(Deserialize)]
pub struct ImportQ {
    space: String,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    name: Option<String>,
    /// Publish imported pages (default true) so readers see them right away.
    #[serde(default)]
    publish: Option<bool>,
}

/// Import an uploaded export. The upload is the only part tied to the client: once it has
/// arrived the import runs on the server as a background job, like API imports.
pub async fn run(
    State(st): State<S>,
    a: Auth,
    Path(source): Path<String>,
    Query(q): Query<ImportQ>,
    body: Bytes,
) -> R<ImportJob> {
    let importer = find(&source).ok_or_else(|| bad("Unknown import source"))?;
    if body.is_empty() {
        return Err(bad("Choose a file to import"));
    }
    let parent = q.parent.clone().filter(|p| !p.is_empty());
    // Check access before doing any parsing work.
    {
        let conn = st.db();
        check_target(&conn, &a.user, &q.space, parent.as_deref())?;
    }
    busy(&q.space)?;
    let info = importer.info();
    let file_name = q.name.clone().unwrap_or_default();
    let job = jobs::start(
        &st,
        &a.user.id,
        ImportJob {
            source: info.id.clone(),
            source_name: info.name.clone(),
            space_id: q.space.clone(),
            parent_id: parent.clone(),
            label: if file_name.is_empty() {
                info.name.clone()
            } else {
                file_name.clone()
            },
            publish: q.publish.unwrap_or(true),
            ..Default::default()
        },
    );
    let job_id = job.id.clone();
    tokio::spawn(async move {
        jobs::step(&job_id, "Reading the file");
        let st2 = st.clone();
        let a2 = a.clone();
        let id2 = job_id.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<ImportReport, AppError> {
            let tree = importer.parse(&file_name, &body).map_err(bad)?;
            jobs::step(&id2, "Saving pages");
            let opts = WriteOpts {
                space_id: q.space,
                parent_id: parent,
                publish: q.publish.unwrap_or(true),
                source_name: info.name,
            };
            let report = write_tree(&st2, &a2.user, &opts, tree)?;
            record_audit(&st2, &a2, &info.id, &opts.space_id, &report);
            Ok(report)
        })
        .await
        .map_err(|e| bad(format!("Import failed: {e}")))
        .and_then(|r| r);
        match result {
            Ok(report) => jobs::finish(&st, &job_id, report),
            Err(e) => jobs::fail(&st, &job_id, e.1, None),
        }
    });
    Ok(Json(job))
}

fn check_target(conn: &Connection, user: &User, space_id: &str, parent: Option<&str>) -> Result<(), AppError> {
    let exists = conn.query_row("SELECT 1 FROM spaces WHERE id=?1 AND archived=0", [space_id], |_| Ok(())).is_ok();
    if !exists {
        return Err(not_found());
    }
    let role = space_role(conn, user, space_id).ok_or_else(|| forbidden("No access to space"))?;
    if role_rank(&role) < 3 {
        return Err(forbidden("You need edit permission in this space"));
    }
    if let Some(p) = parent.filter(|p| !p.is_empty()) {
        let meta = load_page(conn, p)?;
        if meta.space_id != space_id {
            return Err(bad("The parent page is in a different space"));
        }
        require_edit(conn, user, p)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ writer

pub struct WriteOpts {
    pub space_id: String,
    pub parent_id: Option<String>,
    pub publish: bool,
    pub source_name: String,
}

/// Write a parsed tree into a space. Files go to disk first, then every row is written in
/// one transaction so a failed import leaves nothing half-created.
pub fn write_tree(st: &S, user: &User, opts: &WriteOpts, tree: ImportTree) -> Result<ImportReport, AppError> {
    let ImportTree { roots, files, aliases, warnings } = tree;
    if roots.is_empty() {
        return Err(bad("Nothing to import: no pages were found in this file"));
    }
    let mut report = ImportReport { warnings, ..Default::default() };

    // Which files are actually used?
    let mut used: Vec<String> = vec![];
    fn collect_files(n: &Node, out: &mut Vec<String>) {
        if let Content::Page(blocks) = &n.content {
            for b in blocks {
                if let Some(f) = &b.file {
                    if !out.contains(f) {
                        out.push(f.clone());
                    }
                }
            }
        }
        for c in &n.children {
            collect_files(c, out);
        }
    }
    roots.iter().for_each(|n| collect_files(n, &mut used));

    let region = {
        let conn = st.db();
        conn.query_row("SELECT region FROM spaces WHERE id=?1", [&opts.space_id], |r| r.get::<_, String>(0))
            .unwrap_or_else(|_| st.settings().default_region)
    };
    let dir = st.cfg.data_dir.join("regions").join(&region).join("media");
    std::fs::create_dir_all(&dir).map_err(|e| bad(e.to_string()))?;
    let mut media: HashMap<String, (String, ImportFile, std::path::PathBuf)> = HashMap::new();
    for key in used {
        let Some(f) = files.get(&key) else { continue };
        let id = db::uid();
        let path = dir.join(&id);
        std::fs::write(&path, &f.bytes).map_err(|e| bad(e.to_string()))?;
        media.insert(key, (id, f.clone(), path));
    }

    let conn = st.db();
    let result = (|| -> Result<Vec<String>, AppError> {
        let tx = conn.unchecked_transaction()?;
        let now = db::now();
        for (id, f, path) in media.values() {
            tx.execute(
                "INSERT INTO media(id,name,mime,size,path,region,uploaded_by,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![id, f.name, f.mime, f.bytes.len() as i64, path.to_string_lossy(), region, user.id, now],
            )?;
        }
        // Pass 1: create pages so every key has an id.
        let mut ids: HashMap<String, String> = HashMap::new();
        let base_pos: f64 = tx
            .query_row(
                "SELECT COALESCE(MAX(pos),0) FROM pages WHERE space_id=?1 AND parent_id IS ?2",
                params![opts.space_id, opts.parent_id],
                |r| r.get(0),
            )
            .unwrap_or(0.0);
        let mut root_ids = vec![];
        for (i, n) in roots.iter().enumerate() {
            let id = create_pages(&tx, user, opts, n, opts.parent_id.as_deref(), base_pos + (i as f64 + 1.0) * 1024.0, &mut ids, &mut report)?;
            root_ids.push(id);
        }
        for (alias, target) in &aliases {
            if let Some(id) = ids.get(target).cloned() {
                ids.entry(alias.clone()).or_insert(id);
            }
        }
        let media_ids: HashMap<String, String> = media.iter().map(|(k, (id, _, _))| (k.clone(), id.clone())).collect();
        // Pass 2: content, now that links can be resolved.
        let mut all = vec![];
        for n in &roots {
            write_content(&tx, user, n, &ids, &media_ids, &media, &mut report, &mut all)?;
        }
        for id in &all {
            touch_page(&tx, id, &user.id);
            let kind: String = tx.query_row("SELECT kind FROM pages WHERE id=?1", [id], |r| r.get(0))?;
            if opts.publish && kind == "page" {
                api_pages::snapshot(&tx, id, &user.id, &format!("Imported from {}", opts.source_name))?;
            }
            search::reindex(&tx, id);
        }
        tx.commit()?;
        Ok(root_ids)
    })();
    match result {
        Ok(root_ids) => {
            report.root_ids = root_ids;
            report.files = media.len();
            Ok(report)
        }
        Err(e) => {
            for (_, _, path) in media.values() {
                let _ = std::fs::remove_file(path);
            }
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn create_pages(
    conn: &Connection,
    user: &User,
    opts: &WriteOpts,
    n: &Node,
    parent: Option<&str>,
    pos: f64,
    ids: &mut HashMap<String, String>,
    report: &mut ImportReport,
) -> Result<String, AppError> {
    let id = db::uid();
    let now = db::now();
    let kind = match n.content {
        Content::Page(_) => "page",
        Content::Database(_) => "database",
    };
    let title = if n.title.trim().is_empty() { "Untitled".to_string() } else { n.title.trim().chars().take(300).collect() };
    let props = if kind == "database" { json!({"view": "table"}) } else { json!({}) };
    conn.execute(
        "INSERT INTO pages(id,space_id,parent_id,title,icon,kind,status,pos,created_by,created_at,updated_by,updated_at,props)
         VALUES(?1,?2,?3,?4,?5,?6,'draft',?7,?8,?9,?8,?9,?10)",
        params![id, opts.space_id, parent, title, n.icon, kind, pos, user.id, now, props.to_string()],
    )?;
    if kind == "database" {
        report.databases += 1;
    } else {
        report.pages += 1;
    }
    ids.insert(n.key.clone(), id.clone());
    for (i, c) in n.children.iter().enumerate() {
        create_pages(conn, user, opts, c, Some(&id), (i as f64 + 1.0) * 1024.0, ids, report)?;
    }
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
fn write_content(
    conn: &Connection,
    user: &User,
    n: &Node,
    ids: &HashMap<String, String>,
    media_ids: &HashMap<String, String>,
    media: &HashMap<String, (String, ImportFile, std::path::PathBuf)>,
    report: &mut ImportReport,
    all: &mut Vec<String>,
) -> Result<(), AppError> {
    let id = ids.get(&n.key).cloned().ok_or_else(not_found)?;
    match &n.content {
        Content::Page(blocks) => {
            let mut pos = 1024.0;
            for b in blocks {
                let mut props = if b.props.is_object() { b.props.clone() } else { json!({}) };
                if let Some(fk) = &b.file {
                    match (media_ids.get(fk), media.get(fk)) {
                        (Some(mid), Some((_, f, _))) => {
                            props["media_id"] = json!(mid);
                            if props.get("name").is_none() {
                                props["name"] = json!(f.name);
                            }
                            if props.get("mime").is_none() {
                                props["mime"] = json!(f.mime);
                            }
                        }
                        _ => continue,
                    }
                }
                let text = sanitize_inline(&resolve_links(&b.text, ids));
                api_pages::insert_block(conn, &id, pos, &b.kind, &text, &props, &user.id)?;
                pos += 1024.0;
            }
            if blocks.is_empty() {
                api_pages::insert_block(conn, &id, pos, "p", "", &json!({}), &user.id)?;
            }
        }
        Content::Database(t) => {
            report.rows += write_database(conn, &id, t, &user.id)?;
        }
    }
    all.push(id);
    for c in &n.children {
        write_content(conn, user, c, ids, media_ids, media, report, all)?;
    }
    Ok(())
}

/// Rewrite `href="codex-import:<key>"` to the created page. Links to anything that was not
/// imported as a page (missing pages, files) keep their text but lose the link.
pub fn resolve_links(html: &str, ids: &HashMap<String, String>) -> String {
    let needle = format!("href=\"{LINK_PREFIX}");
    if !html.contains(&needle) {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find(&needle) {
        out.push_str(&rest[..i]);
        let after = &rest[i + needle.len()..];
        let end = after.find('"').unwrap_or(after.len());
        let key = codex_core::text::strip_html(&after[..end]);
        let key = key.split('#').next().unwrap_or_default();
        if let Some(pid) = ids.get(key) {
            out.push_str(&format!("href=\"#/page/{pid}\""));
        }
        rest = after.get(end + 1..).unwrap_or("");
    }
    out.push_str(rest);
    out.replace("<a >", "<a>")
}

/// Select options for a column whose type the source declared.
pub(crate) fn options_for(kind: &str, values: &[&str]) -> Value {
    if kind != "select" && kind != "multi" {
        return json!({});
    }
    let mut distinct: Vec<String> = vec![];
    for v in values {
        let items = if kind == "multi" { split_multi(v) } else { vec![v.trim().to_string()] };
        for it in items {
            if !it.is_empty() && !distinct.contains(&it) {
                distinct.push(it);
            }
        }
    }
    let opts: Vec<Value> = distinct.iter().enumerate().map(|(i, n)| json!({"name": n, "color": COLORS[i % COLORS.len()]})).collect();
    json!({ "options": opts })
}

const COLORS: &[&str] = &["blue", "green", "yellow", "purple", "red", "gray"];

/// Create typed properties for a table and insert its rows. Returns the row count.
fn write_database(conn: &Connection, db_id: &str, t: &Table, user: &str) -> Result<usize, AppError> {
    let mut prop_ids = vec![];
    let mut kinds = vec![];
    for (i, name) in t.columns.iter().enumerate() {
        let col: Vec<&str> = t.rows.iter().map(|r| r.get(i).map(|s| s.as_str()).unwrap_or("")).collect();
        let declared = t.kinds.get(i).map(|k| k.as_str()).unwrap_or("");
        let (kind, options) = if i == 0 {
            ("title".to_string(), json!({}))
        } else if declared.is_empty() {
            infer_column(&col)
        } else {
            (declared.to_string(), options_for(declared, &col))
        };
        let pid = db::uid();
        let name = if name.trim().is_empty() { format!("Column {}", i + 1) } else { name.trim().to_string() };
        conn.execute(
            "INSERT INTO db_props(id,db_id,name,kind,options,pos) VALUES(?1,?2,?3,?4,?5,?6)",
            params![pid, db_id, name, kind, options.to_string(), (i as f64 + 1.0) * 1024.0],
        )?;
        prop_ids.push(pid);
        kinds.push(kind);
    }
    for row in &t.rows {
        let mut vals = Map::new();
        for (i, pid) in prop_ids.iter().enumerate() {
            let raw = row.get(i).map(|s| s.trim()).unwrap_or("");
            if raw.is_empty() {
                continue;
            }
            vals.insert(pid.clone(), cell_value(&kinds[i], raw));
        }
        crate::api_db::insert_row(conn, db_id, &vals, user)?;
    }
    Ok(t.rows.len())
}

pub(crate) fn cell_value(kind: &str, raw: &str) -> Value {
    match kind {
        "number" => parse_number(raw).map(|n| json!(n)).unwrap_or(Value::Null),
        "checkbox" => json!(matches!(raw.to_lowercase().as_str(), "yes" | "true" | "checked" | "x")),
        "date" => json!(parse_date(raw).unwrap_or_default()),
        "multi" => json!(split_multi(raw)),
        _ => json!(raw),
    }
}

fn parse_number(s: &str) -> Option<f64> {
    let t: String = s.trim().trim_start_matches(['$', '€', '£']).trim_end_matches('%').replace(',', "");
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn split_multi(s: &str) -> Vec<String> {
    s.split(", ").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// Notion writes dates like "December 1, 2024", "December 1, 2024 3:00 PM" or ranges
/// "December 1, 2024 → December 3, 2024". ISO dates are accepted too. Returns YYYY-MM-DD.
pub fn parse_date(s: &str) -> Option<String> {
    let s = s.split('→').next()?.trim();
    if let Some(d) = s.get(..10).filter(|d| {
        let b = d.as_bytes();
        b[4] == b'-' && b[7] == b'-' && d.chars().filter(|c| c.is_ascii_digit()).count() == 8
    }) {
        return Some(d.to_string());
    }
    const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let mut parts = s.split_whitespace();
    let m = parts.next()?.to_lowercase();
    let month = MONTHS.iter().position(|x| *x == m || (m.len() >= 3 && x.starts_with(&m)))? + 1;
    let day: u32 = parts.next()?.trim_end_matches(',').parse().ok()?;
    let year: u32 = parts.next()?.trim_end_matches(',').parse().ok()?;
    if !(1..=31).contains(&day) || !(1000..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Pick a Codex property type for a column from its values.
pub fn infer_column(values: &[&str]) -> (String, Value) {
    let vals: Vec<&str> = values.iter().map(|v| v.trim()).filter(|v| !v.is_empty()).collect();
    if vals.is_empty() {
        return ("text".into(), json!({}));
    }
    let all = |f: &dyn Fn(&str) -> bool| vals.iter().all(|v| f(v));
    if all(&|v| matches!(v.to_lowercase().as_str(), "yes" | "no")) {
        return ("checkbox".into(), json!({}));
    }
    if all(&|v| parse_number(v).is_some()) {
        return ("number".into(), json!({}));
    }
    if all(&|v| parse_date(v).is_some()) {
        return ("date".into(), json!({}));
    }
    if all(&|v| (v.starts_with("http://") || v.starts_with("https://")) && !v.contains(' ')) {
        return ("url".into(), json!({}));
    }
    // Low-cardinality, short values that repeat look like a select.
    let options_for = |items: Vec<String>| {
        let mut distinct: Vec<String> = vec![];
        for v in items {
            if !distinct.contains(&v) {
                distinct.push(v);
            }
        }
        distinct
    };
    let short = all(&|v| v.chars().count() <= 40 && !v.contains('\n') && !v.contains(".md"));
    if short {
        let has_multi = vals.iter().any(|v| v.contains(", "));
        let items: Vec<String> = if has_multi { vals.iter().flat_map(|v| split_multi(v)).collect() } else { vals.iter().map(|v| v.to_string()).collect() };
        let total = items.len();
        let distinct = options_for(items);
        if distinct.len() <= 12 && distinct.len() < total && distinct.iter().all(|d| d.chars().count() <= 30) {
            let opts: Vec<Value> = distinct.iter().enumerate().map(|(i, n)| json!({"name": n, "color": COLORS[i % COLORS.len()]})).collect();
            return (if has_multi { "multi" } else { "select" }.into(), json!({ "options": opts }));
        }
    }
    ("text".into(), json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(parse_date("December 1, 2024").as_deref(), Some("2024-12-01"));
        assert_eq!(parse_date("Jan 5, 2023 3:00 PM").as_deref(), Some("2023-01-05"));
        assert_eq!(parse_date("March 2, 2024 → March 4, 2024").as_deref(), Some("2024-03-02"));
        assert_eq!(parse_date("2024-07-09").as_deref(), Some("2024-07-09"));
        assert_eq!(parse_date("Hello world"), None);
    }

    #[test]
    fn columns() {
        assert_eq!(infer_column(&["Yes", "No", ""]).0, "checkbox");
        assert_eq!(infer_column(&["1", "2.5", "$1,000"]).0, "number");
        assert_eq!(infer_column(&["Done", "To do", "Done"]).0, "select");
        assert_eq!(infer_column(&["a, b", "b", "a"]).0, "multi");
        assert_eq!(infer_column(&["one note", "another note"]).0, "text");
        assert_eq!(infer_column(&["https://a.com", "https://b.com"]).0, "url");
    }

    #[test]
    fn links_resolve() {
        let ids = HashMap::from([("a/B.md".to_string(), "p1".to_string())]);
        let html = "<a href=\"codex-import:a/B.md#x\">B</a> and <a href=\"codex-import:x.md\">x</a>";
        assert_eq!(resolve_links(html, &ids), "<a href=\"#/page/p1\">B</a> and <a>x</a>");
    }
}

#[cfg(test)]
mod date_tests {
    #[test]
    fn parse_date_does_not_cut_inside_a_character() {
        // byte 10 falls inside 'é'
        assert_eq!(super::parse_date("2024-01-0é"), None);
        assert_eq!(super::parse_date("2024-01-05"), Some("2024-01-05".into()));
    }
}
