//! Notion importer that reads pages straight from the Notion API with an internal
//! connection's API token, for when an export isn't an option.
//!
//! Only content shared with the connection is visible (sharing a page shares its
//! subpages). Files hosted by Notion come back as signed URLs that expire after an hour,
//! so they are downloaded during the import, like the files in an export.

use super::{
    jobs::Progress,
    sink::{Sink, LINKED_PAGE},
    ImportBlock, ImportFile, LINK_PREFIX,
};
use codex_core::outline::set_indent;
use codex_core::text::escape_html;
use codex_core::{ImportReport, ImportSource, RemoteItem};
use futures::future::BoxFuture;
use regex::Regex;
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const API_BASE: &str = "https://api.notion.com/v1";
pub const NOTION_VERSION: &str = "2026-03-11";
/// Notion allows about three requests per second per connection.
const MIN_INTERVAL: Duration = Duration::from_millis(340);
const MAX_ROWS: usize = 10_000;
/// Largest single file downloaded from Notion.
const MAX_FILE: usize = 512 * 1024 * 1024;

/// API base URL; `CODEX_NOTION_API_URL` overrides it (for testing against a mock or a proxy).
pub fn api_base() -> String {
    std::env::var("CODEX_NOTION_API_URL").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| API_BASE.to_string())
}

pub fn info() -> ImportSource {
    ImportSource {
        id: "notion-api".into(),
        name: "Notion (connect with API token)".into(),
        description: "Import straight from your Notion workspace, without exporting. Brings pages, subpages, databases, images and attachments.".into(),
        accept: String::new(),
        help: "1. In Notion, go to app.notion.com/developers/connections (you need to be a workspace owner), choose New connection, give it a name, pick \"API token\" and create it.\n2. On its Configuration tab, copy the API token.\n3. Give it access to what you want to import: on the Content access tab choose Edit access and pick the pages, or open a page in Notion and use ••• → Connections → Add connection. Subpages are included automatically.\n4. Paste the token below and choose Connect. The token is only used for this import and is not saved.".into(),
        mode: "token".into(),
    }
}

fn hex_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([0-9a-f]{32})(?:[?#].*)?$").unwrap())
}

/// Notion ids come with and without dashes; use one form for keys.
pub fn norm(id: &str) -> String {
    id.chars().filter(|c| *c != '-').collect::<String>().to_lowercase()
}

/// The page id in a Notion URL or relative link ("/Title-<id>", "https://www.notion.so/…-<id>?pvs=4").
fn notion_link_id(url: &str) -> Option<String> {
    let u = url.trim();
    let internal = u.starts_with('/') || u.contains("notion.so/") || u.contains("notion.site/") || u.contains("notion.com/");
    if !internal {
        return None;
    }
    let path = u.split(['?', '#']).next().unwrap_or("").replace('-', "");
    hex_re().captures(&path.to_lowercase()).map(|c| c[1].to_string())
}

// ------------------------------------------------------------------ HTTP client

enum ApiErr {
    /// Not shared with the connection, deleted, or not visible.
    NotFound,
    Fatal(String),
}

struct Client<'a> {
    http: &'a reqwest::Client,
    base: String,
    token: String,
    last: Option<Instant>,
}

impl<'a> Client<'a> {
    async fn call(&mut self, method: Method, path: &str, body: Option<&Value>) -> Result<Value, ApiErr> {
        for attempt in 0..6u32 {
            if let Some(l) = self.last {
                let e = l.elapsed();
                if e < MIN_INTERVAL {
                    tokio::time::sleep(MIN_INTERVAL - e).await;
                }
            }
            self.last = Some(Instant::now());
            let mut rb = self
                .http
                .request(method.clone(), format!("{}{}", self.base, path))
                .bearer_auth(&self.token)
                .header("Notion-Version", NOTION_VERSION);
            if let Some(b) = body {
                rb = rb.json(b);
            }
            let res = match rb.send().await {
                Ok(r) => r,
                Err(_) if attempt < 3 => {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                Err(e) => return Err(ApiErr::Fatal(format!("Could not reach Notion ({})", e.without_url()))),
            };
            let status = res.status();
            if status.as_u16() == 429 || status.is_server_error() {
                let wait = res
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(1u64 << attempt)
                    .min(30);
                tokio::time::sleep(Duration::from_secs(wait)).await;
                continue;
            }
            let v: Value = res.json().await.unwrap_or(Value::Null);
            if status.is_success() {
                return Ok(v);
            }
            let msg = v["message"].as_str().unwrap_or("").to_string();
            return Err(match status.as_u16() {
                401 => ApiErr::Fatal(
                    "Notion didn't accept this token. Copy the API token again from your connection's Configuration tab.".into(),
                ),
                404 => ApiErr::NotFound,
                _ => ApiErr::Fatal(format!("Notion returned an error: {msg}")),
            });
        }
        Err(ApiErr::Fatal("Notion is rate limiting this connection. Wait a minute and try again.".into()))
    }

    async fn get(&mut self, path: &str) -> Result<Value, ApiErr> {
        self.call(Method::GET, path, None).await
    }

    /// Every result of a paginated endpoint, up to `cap`.
    async fn all(&mut self, method: Method, path: &str, body: Value, cap: usize) -> Result<(Vec<Value>, bool), ApiErr> {
        let mut out = vec![];
        let mut cursor: Option<String> = None;
        loop {
            let (p, b) = if method == Method::GET {
                let sep = if path.contains('?') { '&' } else { '?' };
                let p = match &cursor {
                    Some(c) => format!("{path}{sep}page_size=100&start_cursor={c}"),
                    None => format!("{path}{sep}page_size=100"),
                };
                (p, None)
            } else {
                let mut b = body.clone();
                b["page_size"] = json!(100);
                if let Some(c) = &cursor {
                    b["start_cursor"] = json!(c);
                }
                (path.to_string(), Some(b))
            };
            let v = self.call(method.clone(), &p, b.as_ref()).await?;
            out.extend(v["results"].as_array().cloned().unwrap_or_default());
            if out.len() >= cap {
                out.truncate(cap);
                return Ok((out, true));
            }
            match (v["has_more"].as_bool(), v["next_cursor"].as_str()) {
                (Some(true), Some(c)) => cursor = Some(c.to_string()),
                _ => return Ok((out, false)),
            }
        }
    }
}

fn fatal(e: ApiErr) -> String {
    match e {
        ApiErr::NotFound => "Notion couldn't find that page. Make sure it's shared with your connection.".into(),
        ApiErr::Fatal(m) => m,
    }
}

// ------------------------------------------------------------------ listing

/// Pages and databases the token can see, for the picker.
pub async fn list(http: &reqwest::Client, token: &str) -> Result<Vec<RemoteItem>, String> {
    list_with(http, &api_base(), token).await
}

pub async fn list_with(http: &reqwest::Client, base: &str, token: &str) -> Result<Vec<RemoteItem>, String> {
    let mut c = Client { http, base: base.into(), token: token.into(), last: None };
    let (results, _) = c.all(Method::POST, "/search", json!({}), 5000).await.map_err(fatal)?;
    let mut items = vec![];
    for r in results {
        if r["in_trash"].as_bool().unwrap_or(false) || r["archived"].as_bool().unwrap_or(false) {
            continue;
        }
        let id = norm(r["id"].as_str().unwrap_or(""));
        match r["object"].as_str() {
            Some("page") => {
                let parent = &r["parent"];
                let parent_id = match parent["type"].as_str() {
                    Some("page_id") => parent["page_id"].as_str().map(norm),
                    // database rows come with their database
                    Some("data_source_id") | Some("database_id") => continue,
                    _ => None,
                };
                items.push(RemoteItem { id, title: page_title(&r), icon: emoji(&r), kind: "page".into(), parent_id });
            }
            Some("data_source") | Some("database") => {
                let dp = if r["database_parent"].is_object() { &r["database_parent"] } else { &r["parent"] };
                let parent_id = (dp["type"].as_str() == Some("page_id")).then(|| dp["page_id"].as_str().map(norm)).flatten();
                let title = plain(&r["title"]);
                items.push(RemoteItem {
                    id,
                    title: if title.is_empty() { "Untitled database".into() } else { title },
                    icon: emoji(&r),
                    kind: "database".into(),
                    parent_id,
                });
            }
            _ => {}
        }
    }
    let ids: HashSet<String> = items.iter().map(|i| i.id.clone()).collect();
    for it in items.iter_mut() {
        if it.parent_id.as_ref().map(|p| !ids.contains(p)).unwrap_or(false) {
            it.parent_id = None;
        }
    }
    Ok(items)
}

// ------------------------------------------------------------------ importing

/// Import the chosen items into a space. Pages are saved as they are read and recorded in
/// `import_links`, so running the same import again skips what's done and continues.
/// On failure the error comes with a report of what was saved before it stopped.
pub async fn import(
    sink: Sink,
    http: &reqwest::Client,
    token: &str,
    items: &[RemoteItem],
    parent: Option<String>,
    progress: Option<Progress>,
    refresh: bool,
) -> Result<ImportReport, (String, ImportReport)> {
    import_with(sink, http, &api_base(), token, items, progress, parent, refresh).await
}

#[allow(clippy::too_many_arguments)]
pub async fn import_with(
    sink: Sink,
    http: &reqwest::Client,
    base: &str,
    token: &str,
    items: &[RemoteItem],
    progress: Option<Progress>,
    parent: Option<String>,
    refresh: bool,
) -> Result<ImportReport, (String, ImportReport)> {
    let mut b = Builder {
        refresh,
        c: Client {
            http,
            base: base.into(),
            token: token.into(),
            last: None,
        },
        allow_http: base != API_BASE,
        visited: HashSet::new(),
        sink,
        missing: 0,
        unsupported: 0,
        failed_files: vec![],
        progress,
        read: 0,
        dest: parent.clone(),
        roots: HashMap::new(),
    };
    // Notion's API doesn't expose the sidebar order of top-level pages; sort them by title,
    // numbers compared as numbers ("4.3 VPN" before "4.10 …"). Subpages keep Notion's order.
    // An item whose parent is also chosen comes along with that parent, in its place.
    let chosen: HashSet<String> = items.iter().map(|i| norm(&i.id)).collect();
    let mut roots: Vec<&RemoteItem> = items
        .iter()
        .filter(|i| {
            !i.parent_id
                .as_deref()
                .map(|p| chosen.contains(&norm(p)))
                .unwrap_or(false)
        })
        .collect();
    roots.sort_by(|a, b| natural_cmp(&a.title, &b.title));
    let mut base_pos = b.sink.end_pos(parent.as_deref());
    let result: Result<(), String> = async {
        for it in roots {
            let id = norm(&it.id);
            let pos = base_pos;
            base_pos += 1024.0;
            let pid = if it.kind == "database" {
                b.data_source(
                    id.clone(),
                    it.title.clone(),
                    parent.clone(),
                    pos,
                    String::new(),
                )
                .await?
            } else {
                b.page(id.clone(), Some(it.title.clone()), parent.clone(), pos)
                    .await?
            };
            match pid {
                Some(p) => {
                    if it.kind != "database" {
                        b.roots.insert(id.clone(), p.clone());
                    }
                    b.sink.report.root_ids.push(p)
                }
                None if !b.visited.contains(&id) => b.missing += 1,
                None => {}
            }
        }
        Ok(())
    }
    .await;
    // Links between pages: resolve what we can. Only a finished run sends the rest to Notion,
    // so a resumed run can still resolve links to pages it hasn't reached yet.
    b.sink.fix_links(result.is_ok());
    let mut report = b.sink.report.clone();
    if let Err(e) = result {
        return Err((e, report));
    }
    if report.root_ids.is_empty() && report.skipped == 0 {
        return Err(("Notion didn't return any of the chosen pages. Make sure they're shared with your connection.".into(), report));
    }
    if b.missing > 0 {
        report.warnings.push(format!(
            "{} item(s) weren't shared with the connection or no longer exist, and were skipped.",
            b.missing
        ));
    }
    if b.unsupported > 0 {
        report.warnings.push(format!(
            "{} block(s) of a type Codex doesn't support were skipped.",
            b.unsupported
        ));
    }
    for f in b.failed_files.iter().take(20) {
        report.warnings.push(format!(
            "Couldn't download \"{f}\" from Notion; it was skipped."
        ));
    }
    if b.failed_files.len() > 20 {
        report.warnings.push(format!(
            "…and {} more files couldn't be downloaded.",
            b.failed_files.len() - 20
        ));
    }
    Ok(report)
}

/// Compare titles with runs of digits compared as numbers.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = vec![];
        for c in s.to_lowercase().chars() {
            let d = c.is_ascii_digit();
            match out.last_mut() {
                Some((pd, cur)) if *pd == d => cur.push(c),
                _ => out.push((d, c.to_string())),
            }
        }
        out
    }
    let (pa, pb) = (parts(a), parts(b));
    for (x, y) in pa.iter().zip(pb.iter()) {
        let o = match (x.0, y.0) {
            (true, true) => {
                let (xa, ya) = (x.1.trim_start_matches('0'), y.1.trim_start_matches('0'));
                xa.len().cmp(&ya.len()).then_with(|| xa.cmp(ya))
            }
            _ => x.1.cmp(&y.1),
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    pa.len().cmp(&pb.len())
}

struct Builder<'a> {
    c: Client<'a>,
    /// Read pages an earlier run finished again, replacing their content.
    refresh: bool,
    allow_http: bool,
    visited: HashSet<String>,
    sink: Sink,
    missing: usize,
    unsupported: usize,
    failed_files: Vec<String>,
    progress: Option<Progress>,
    /// Pages, rows and databases handled so far, for progress.
    read: usize,
    /// Where the chosen items go.
    dest: Option<String>,
    /// Chosen pages placed at `dest` in this run (Notion id -> Codex id). Notion's search
    /// doesn't always give a page's parent (more than 5,000 results, or a page inside a
    /// column or toggle), so a subpage can be chosen as if it were top level; when its
    /// parent is read, it moves there.
    roots: HashMap<String, String>,
}

const CONTAINERS: &[&str] = &[
    "column_list",
    "column",
    "synced_block",
    "meeting_notes",
    "transcription",
    "tab",
    "toggle",
    "bulleted_list_item",
    "numbered_list_item",
    "to_do",
    "quote",
    "callout",
    "paragraph",
    "heading_1",
    "heading_2",
    "heading_3",
    "heading_4",
];

impl<'a> Builder<'a> {
    fn tick(&mut self, title: &str) {
        self.read += 1;
        if let Some(p) = &self.progress {
            p(self.read, title);
        }
    }

    async fn list(&mut self, id: &str) -> Result<Vec<Value>, String> {
        match self
            .c
            .all(
                Method::GET,
                &format!("/blocks/{id}/children"),
                Value::Null,
                50_000,
            )
            .await
        {
            Ok((l, _)) => Ok(l),
            Err(ApiErr::NotFound) => Ok(vec![]),
            Err(e) => Err(fatal(e)),
        }
    }

    /// A page Notion shows inside `pid`: import it there, or move it there if it was placed
    /// at the top as a chosen item (in this run or an earlier one).
    async fn subpage(
        &mut self,
        id: String,
        title: Option<String>,
        pid: &str,
        pos: f64,
    ) -> Result<Option<String>, String> {
        if let Some(cid) = self.roots.remove(&id) {
            self.sink.set_parent(&cid, Some(pid), pos);
            self.sink.report.root_ids.retain(|r| r != &cid);
            return Ok(Some(cid));
        }
        if !self.visited.contains(&id) && self.dest.as_deref() != Some(pid) {
            if let Some(l) = self.sink.lookup(&id).filter(|l| l.kind == "page") {
                if self.sink.parent_of(&l.page_id) == self.dest {
                    self.sink.set_parent(&l.page_id, Some(pid), pos);
                }
            }
        }
        self.page(id, title, Some(pid.to_string()), pos).await
    }

    /// Import one page under `parent` at `pos`; returns its Codex id.
    fn page(
        &mut self,
        id: String,
        hint: Option<String>,
        parent: Option<String>,
        pos: f64,
    ) -> BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(async move {
            if !self.visited.insert(id.clone()) {
                return Ok(None);
            }
            // Already imported?
            if let Some(l) = self.sink.lookup(&id).filter(|l| l.kind == "page") {
                if l.complete && !self.refresh {
                    self.sink.set_pos(&l.page_id, pos);
                    self.sink.skip(&l.page_id, l.subtree);
                    self.tick(hint.as_deref().unwrap_or("page"));
                    if !l.subtree {
                        self.discover(&id, &l.page_id).await?;
                        self.sink.mark(&id, true, true);
                    }
                    return Ok(Some(l.page_id));
                }
                // interrupted last time, or refreshing: read it again into the same page
                self.sink.set_pos(&l.page_id, pos);
                self.sink.report.pages += 1;
                return self.fill_page(id, l.page_id).await.map(Some);
            }
            // From an import made before links were recorded: same title in the same place.
            if let Some(title) = &hint {
                if let Some(pid) = self.sink.adopt(parent.as_deref(), title, "page") {
                    self.sink.record(&id, &pid, "page", true, false);
                    self.sink.set_pos(&pid, pos);
                    if self.refresh {
                        self.sink.report.pages += 1;
                        return self.fill_page(id, pid).await.map(Some);
                    }
                    self.sink.report.skipped += 1;
                    self.tick(title);
                    self.discover(&id, &pid).await?;
                    self.sink.mark(&id, true, true);
                    return Ok(Some(pid));
                }
            }
            let page = match self.c.get(&format!("/pages/{id}")).await {
                Ok(p) => p,
                Err(ApiErr::NotFound) => {
                    self.missing += 1;
                    return Ok(None);
                }
                Err(e) => return Err(fatal(e)),
            };
            if page["in_trash"].as_bool().unwrap_or(false)
                || page["archived"].as_bool().unwrap_or(false)
            {
                return Ok(None);
            }
            let title = page_title(&page);
            if hint.is_none() {
                if let Some(pid) = self.sink.adopt(parent.as_deref(), &title, "page") {
                    self.sink.record(&id, &pid, "page", true, false);
                    self.sink.set_pos(&pid, pos);
                    if self.refresh {
                        self.sink.report.pages += 1;
                        return self.fill_page(id, pid).await.map(Some);
                    }
                    self.sink.report.skipped += 1;
                    self.tick(&title);
                    self.discover(&id, &pid).await?;
                    self.sink.mark(&id, true, true);
                    return Ok(Some(pid));
                }
            }
            let pid =
                self.sink
                    .create(&id, parent.as_deref(), &title, &emoji(&page), "page", pos)?;
            self.fill_page(id, pid).await.map(Some)
        })
    }

    /// Read a page's content into an existing (empty or half-written) Codex page.
    async fn fill_page(&mut self, id: String, pid: String) -> Result<String, String> {
        let title = {
            self.sink
                .st
                .db()
                .query_row("SELECT title FROM pages WHERE id=?1", [&pid], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap_or_default()
        };
        self.tick(&title);
        let raw = self.list(&id).await?;
        let mut files = HashMap::new();
        let mut out = vec![];
        let mut child_pos = 1024.0;
        for b in raw {
            self.block(&b, &mut out, &pid, &mut child_pos, &mut files, 0)
                .await?;
        }
        self.sink.write_page(&id, &pid, out, files)?;
        self.sink.mark(&id, true, true);
        Ok(pid)
    }

    /// For a page that is already imported: walk its blocks only to find subpages and
    /// databases (no content, no files), importing whichever are new.
    fn discover<'s>(
        &'s mut self,
        block_id: &'s str,
        pid: &'s str,
    ) -> BoxFuture<'s, Result<(), String>> {
        Box::pin(async move {
            let mut pos = 1024.0;
            self.discover_into(block_id, pid, &mut pos).await
        })
    }

    fn discover_into<'s>(
        &'s mut self,
        block_id: &'s str,
        pid: &'s str,
        pos: &'s mut f64,
    ) -> BoxFuture<'s, Result<(), String>> {
        Box::pin(async move {
            for b in self.list(block_id).await? {
                let ty = b["type"].as_str().unwrap_or("").to_string();
                let id = norm(b["id"].as_str().unwrap_or(""));
                match ty.as_str() {
                    "child_page" => {
                        let title = b["child_page"]["title"].as_str().map(String::from);
                        let p = *pos;
                        *pos += 1024.0;
                        self.subpage(id, title, pid, p).await?;
                    }
                    "child_database" => {
                        let title = b["child_database"]["title"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                        self.database(id, title, pid.to_string(), pos).await?;
                    }
                    t if CONTAINERS.contains(&t)
                        && b["has_children"].as_bool().unwrap_or(false) =>
                    {
                        self.discover_into(&id, pid, pos).await?;
                    }
                    _ => {}
                }
            }
            Ok(())
        })
    }

    /// A database (container) from a child_database block: each of its data sources.
    fn database<'s>(
        &'s mut self,
        id: String,
        hint: String,
        parent: String,
        pos: &'s mut f64,
    ) -> BoxFuture<'s, Result<Vec<String>, String>> {
        Box::pin(async move {
            // a database we finished before: nothing to read
            if let Some(l) = self
                .sink
                .lookup(&id)
                .filter(|l| l.kind == "database" && l.subtree && !self.refresh)
            {
                self.sink.set_pos(&l.page_id, *pos);
                *pos += 1024.0;
                self.sink.skip(&l.page_id, true);
                self.tick(&hint);
                return Ok(vec![l.page_id]);
            }
            let db = match self.c.get(&format!("/databases/{id}")).await {
                Ok(d) => d,
                Err(ApiErr::NotFound) => {
                    self.missing += 1;
                    return Ok(vec![]);
                }
                Err(e) => return Err(fatal(e)),
            };
            let db_title = Some(plain(&db["title"]))
                .filter(|t| !t.is_empty())
                .unwrap_or(hint);
            let sources = db["data_sources"].as_array().cloned().unwrap_or_default();
            let mut out = vec![];
            for s in &sources {
                let sid = norm(s["id"].as_str().unwrap_or(""));
                let name = s["name"].as_str().unwrap_or("").to_string();
                let title = if sources.len() == 1 || name.is_empty() {
                    db_title.clone()
                } else {
                    name
                };
                let p = *pos;
                *pos += 1024.0;
                if let Some(pid) = self
                    .data_source(sid, title, Some(parent.clone()), p, emoji(&db))
                    .await?
                {
                    out.push(pid);
                }
            }
            // links and mentions point at the database id; send them to its first data source
            if let Some(first) = out.first() {
                self.sink.record(&id, first, "database", true, true);
            }
            Ok(out)
        })
    }

    fn data_source(
        &mut self,
        id: String,
        hint: String,
        parent: Option<String>,
        pos: f64,
        icon: String,
    ) -> BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(async move {
            if !self.visited.insert(id.clone()) {
                return Ok(None);
            }
            let existing = self.sink.lookup(&id).filter(|l| l.kind == "database");
            if let Some(l) = existing.as_ref().filter(|l| l.subtree && !self.refresh) {
                self.sink.set_pos(&l.page_id, pos);
                self.sink.skip(&l.page_id, true);
                self.tick(&hint);
                return Ok(Some(l.page_id.clone()));
            }
            let ds = match self.c.get(&format!("/data_sources/{id}")).await {
                Ok(d) => d,
                Err(ApiErr::NotFound) => {
                    self.missing += 1;
                    return Ok(None);
                }
                Err(e) => return Err(fatal(e)),
            };
            let title = Some(plain(&ds["title"]))
                .filter(|t| !t.is_empty())
                .unwrap_or(hint);
            self.tick(&title);
            // columns: the title property first, then the rest in Notion's order
            let mut cols: Vec<(String, String)> = vec![];
            if let Some(props) = ds["properties"].as_object() {
                for (name, p) in props {
                    let kind = p["type"].as_str().unwrap_or("").to_string();
                    if kind == "title" {
                        cols.insert(0, (name.clone(), kind));
                    } else if !matches!(
                        kind.as_str(),
                        "relation" | "rollup" | "button" | "verification" | "place"
                    ) {
                        cols.push((name.clone(), kind));
                    }
                }
            }
            if cols.first().map(|c| c.1 != "title").unwrap_or(true) {
                cols.insert(0, ("Name".into(), "title".into()));
            }
            // Notion's first view decides the column order, the row order and how the
            // database opens (table, board or cards)
            let (view, view_count) = self.first_view(&id).await;
            order_columns(&mut cols, &ds, &view);
            let sorts = view["sorts"].as_array().filter(|s| !s.is_empty()).cloned();
            let query = format!("/data_sources/{id}/query");
            let (rows, capped) = match sorts {
                Some(s) => match self.c.all(Method::POST, &query, json!({ "sorts": s }), MAX_ROWS).await {
                    Ok(r) => r,
                    // a sort Notion won't take back from its own view: fall back to its default order
                    Err(ApiErr::Fatal(_)) => self.c.all(Method::POST, &query, json!({}), MAX_ROWS).await.map_err(fatal)?,
                    Err(e) => return Err(fatal(e)),
                },
                None => self.c.all(Method::POST, &query, json!({}), MAX_ROWS).await.map_err(fatal)?,
            };
            if view_count > 1 {
                self.sink.report.warnings.push(format!(
                    "\"{title}\" has {view_count} views in Notion. Codex keeps one view per database, so it opens like the first one (\"{}\").",
                    view["name"].as_str().unwrap_or("Default view")
                ));
            }
            if capped {
                self.sink.report.warnings.push(format!("\"{title}\" has more than {MAX_ROWS} rows; only the first {MAX_ROWS} were imported."));
            }
            let table: Vec<(String, String, Vec<(String, String)>, Value)> = rows
                .iter()
                .map(|row| {
                    let rt = page_title(row);
                    let vals = cols
                        .iter()
                        .map(|(n, k)| {
                            (
                                n.clone(),
                                if k == "title" {
                                    rt.clone()
                                } else {
                                    prop_text(&row["properties"][n])
                                },
                            )
                        })
                        .collect();
                    (
                        norm(row["id"].as_str().unwrap_or("")),
                        rt,
                        vals,
                        row.clone(),
                    )
                })
                .collect();
            // the Codex database: from a previous run, from an older import (same title), or new
            let (pid, legacy) = match existing {
                Some(l) => (l.page_id, false),
                None => match self.sink.adopt(parent.as_deref(), &title, "database") {
                    Some(p) => {
                        self.sink.record(&id, &p, "database", false, false);
                        self.sink.report.skipped += 1;
                        (p, true)
                    }
                    None => {
                        let icon = Some(emoji(&ds)).filter(|e| !e.is_empty()).unwrap_or(icon);
                        let p = self.sink.create(
                            &id,
                            parent.as_deref(),
                            &title,
                            &icon,
                            "database",
                            pos,
                        )?;
                        let kinds: Vec<(String, String)> = cols
                            .iter()
                            .map(|(n, k)| (n.clone(), codex_kind(k).to_string()))
                            .collect();
                        let values: Vec<Vec<String>> = table
                            .iter()
                            .map(|t| t.2.iter().map(|v| v.1.clone()).collect())
                            .collect();
                        self.sink.create_props(&p, &kinds, &values)?;
                        let group = view["configuration"]["group_by"]["property_id"]
                            .as_str()
                            .and_then(|pid| prop_name_by_id(&ds, pid));
                        self.sink.set_db_view(&p, codex_view(view["type"].as_str().unwrap_or("")), group.as_deref());
                        (p, false)
                    }
                },
            };
            self.sink.set_pos(&pid, pos);
            let props = self.sink.db_props(&pid);
            let mut row_pos = 1024.0;
            for (rid, row_title, values, row) in table {
                let prior = self.sink.lookup(&rid);
                if legacy && prior.is_none() {
                    // rows of a database imported before links were recorded are already there
                    self.sink.record(&rid, &pid, "row", true, true);
                } else if prior.is_none() {
                    self.sink.insert_row(&pid, &rid, &props, &values)?;
                }
                // the row's own page content
                match self.sink.lookup(&rid) {
                    Some(l) if l.subtree && !(self.refresh && l.kind == "page") => {
                        if l.kind == "page" {
                            self.sink.set_pos(&l.page_id, row_pos);
                            row_pos += 1024.0;
                        }
                        continue;
                    }
                    Some(l) if l.kind == "page" => {
                        self.visited.insert(rid.clone());
                        self.sink.set_pos(&l.page_id, row_pos);
                        row_pos += 1024.0;
                        if l.complete && !self.refresh {
                            self.discover(&rid, &l.page_id).await?;
                            self.sink.mark(&rid, true, true);
                        } else {
                            self.fill_page(rid, l.page_id).await?;
                        }
                        continue;
                    }
                    _ => {}
                }
                if !self.visited.insert(rid.clone()) {
                    continue;
                }
                self.tick(&row_title);
                if legacy {
                    // an older import may have made a page for this row already
                    if let Some(p) = self.sink.adopt(Some(&pid), &row_title, "page") {
                        self.sink.record(&rid, &p, "page", true, false);
                        self.discover(&rid, &p).await?;
                        self.sink.mark(&rid, true, true);
                        continue;
                    }
                }
                let raw = self.list(&rid).await?;
                if raw.is_empty() {
                    self.sink.mark(&rid, true, true);
                    continue;
                }
                let p = self.sink.create(
                    &rid,
                    Some(&pid),
                    &row_title,
                    &emoji(&row),
                    "page",
                    row_pos,
                )?;
                row_pos += 1024.0;
                let mut files = HashMap::new();
                let mut out = vec![];
                let mut child_pos = 1024.0;
                for b in raw {
                    self.block(&b, &mut out, &p, &mut child_pos, &mut files, 0)
                        .await?;
                }
                self.sink.write_page(&rid, &p, out, files)?;
                self.sink.mark(&rid, true, true);
            }
            self.sink.finish_database(&pid);
            self.sink.mark(&id, true, true);
            Ok(Some(pid))
        })
    }

    /// Convert one block (and what's nested in it) into `out`, at nesting `depth`; subpages
    /// are imported under `pid` at `child_pos` and leave a link behind.
    #[allow(clippy::too_many_arguments)]
    fn block<'s>(
        &'s mut self,
        b: &'s Value,
        out: &'s mut Vec<ImportBlock>,
        pid: &'s str,
        child_pos: &'s mut f64,
        files: &'s mut HashMap<String, ImportFile>,
        depth: usize,
    ) -> BoxFuture<'s, Result<(), String>> {
        Box::pin(async move {
            let ty = b["type"].as_str().unwrap_or("");
            let d = &b[ty];
            let id = norm(b["id"].as_str().unwrap_or(""));
            // a column list and its columns only exist to hold content, and Notion's docs
            // don't promise `has_children` on them: always read what's inside
            let has_children = b["has_children"].as_bool().unwrap_or(false)
                || matches!(ty, "column_list" | "column");
            let text = || rich(&d["rich_text"]);
            let start = out.len();
            // where this block's children go: one level deeper, on the same level for
            // containers Notion doesn't draw (synced blocks, tabs...), or nowhere
            let mut child_depth = Some(depth + 1);
            // read children from another block (a duplicate synced block shows the original's)
            let mut children_of = id.clone();
            match ty {
                "paragraph" => out.push(ImportBlock::new("p", text())),
                "heading_1" | "heading_2" | "heading_3" | "heading_4" => {
                    let kind = match ty {
                        "heading_1" => "h1",
                        "heading_2" => "h2",
                        _ => "h3",
                    };
                    let mut blk = ImportBlock::new(kind, text());
                    if d["is_toggleable"].as_bool().unwrap_or(false) {
                        blk.props["toggle"] = json!(true);
                    }
                    out.push(blk);
                }
                "bulleted_list_item" => out.push(ImportBlock::new("bullet", text())),
                "toggle" => out.push(ImportBlock::new("toggle", text())),
                "numbered_list_item" => out.push(ImportBlock::new("numbered", text())),
                "to_do" => out.push(
                    ImportBlock::new("todo", text())
                        .with_props(json!({ "checked": d["checked"].as_bool().unwrap_or(false) })),
                ),
                "quote" => out.push(ImportBlock::new("quote", text())),
                "callout" => {
                    let em = d["icon"]["emoji"].as_str().unwrap_or("💡").to_string();
                    out.push(ImportBlock::new("callout", text()).with_props(
                        json!({ "tone": tone(d["color"].as_str().unwrap_or("")), "emoji": em }),
                    ));
                }
                "code" => {
                    child_depth = None;
                    let code = plain(&d["rich_text"]);
                    out.push(
                        ImportBlock::new("code", escape_html(&code))
                            .with_props(json!({ "lang": d["language"].as_str().unwrap_or("") })),
                    );
                }
                "equation" => out.push(
                    ImportBlock::new("code", escape_html(d["expression"].as_str().unwrap_or("")))
                        .with_props(json!({ "lang": "latex" })),
                ),
                "divider" => out.push(ImportBlock::new("divider", "")),
                "image" | "file" | "pdf" | "video" | "audio" => {
                    if let Some(blk) = self.media(ty, &id, d, files).await {
                        out.push(blk);
                    }
                }
                "bookmark" | "embed" | "link_preview" => {
                    if let Some(u) = d["url"].as_str().filter(|u| u.starts_with("http")) {
                        out.push(ImportBlock::new("embed", "").with_props(json!({ "url": u })));
                    }
                }
                "table" => {
                    child_depth = None;
                    let header = d["has_column_header"].as_bool().unwrap_or(false);
                    let row_header = d["has_row_header"].as_bool().unwrap_or(false);
                    let rows_raw = self.list(&id).await?;
                    let rows: Vec<Vec<String>> = rows_raw
                        .iter()
                        .filter(|r| r["type"] == "table_row")
                        .map(|r| {
                            r["table_row"]["cells"]
                                .as_array()
                                .map(|cells| cells.iter().map(plain).collect())
                                .unwrap_or_default()
                        })
                        .collect();
                    let flat = rows
                        .iter()
                        .map(|r| r.join(" · "))
                        .collect::<Vec<_>>()
                        .join("\n");
                    out.push(ImportBlock {
                        kind: "table".into(),
                        text: String::new(),
                        props: json!({ "rows": rows, "header": header, "row_header": row_header, "plain": flat }),
                        file: None,
                    });
                }
                "column_list" => out.push(ImportBlock::new("columns", "")),
                "column" => {
                    let mut blk = ImportBlock::new("column", "");
                    if let Some(r) = d["width_ratio"].as_f64().filter(|r| *r > 0.0 && *r <= 1.0) {
                        blk.props["ratio"] = json!(r);
                    }
                    out.push(blk);
                }
                "child_page" => {
                    child_depth = None;
                    let title = d["title"].as_str().map(String::from);
                    let p = *child_pos;
                    *child_pos += 1024.0;
                    if self
                        .subpage(id.clone(), title.clone(), pid, p)
                        .await?
                        .is_some()
                    {
                        let t = title.unwrap_or_else(|| "Untitled".into());
                        out.push(ImportBlock::new(
                            "p",
                            format!("<a href=\"{LINK_PREFIX}{id}\">📄 {}</a>", escape_html(&t)),
                        ));
                    }
                }
                "child_database" => {
                    child_depth = None;
                    let title = d["title"].as_str().unwrap_or("").to_string();
                    let made = self
                        .database(id.clone(), title.clone(), pid.to_string(), child_pos)
                        .await?;
                    if !made.is_empty() {
                        let t = if title.is_empty() {
                            "Database".to_string()
                        } else {
                            title
                        };
                        out.push(ImportBlock::new(
                            "p",
                            format!("<a href=\"{LINK_PREFIX}{id}\">🗃️ {}</a>", escape_html(&t)),
                        ));
                    }
                }
                "link_to_page" => {
                    let target = d["page_id"]
                        .as_str()
                        .or_else(|| d["database_id"].as_str())
                        .or_else(|| d["data_source_id"].as_str())
                        .map(norm);
                    if let Some(t) = target {
                        out.push(ImportBlock::new(
                            "p",
                            format!("<a href=\"{LINK_PREFIX}{t}\">{LINKED_PAGE}</a>"),
                        ));
                    }
                }
                "synced_block" => {
                    child_depth = Some(depth);
                    if let Some(orig) = d["synced_from"]["block_id"].as_str() {
                        children_of = norm(orig);
                    }
                }
                // containers Notion doesn't draw: their content sits on the same level
                "meeting_notes" | "transcription" | "tab" => child_depth = Some(depth),
                "table_of_contents" | "breadcrumb" | "template" => child_depth = None,
                _ => {
                    if d["rich_text"].is_array() {
                        out.push(ImportBlock::new("p", text()));
                    } else {
                        self.unsupported += 1;
                    }
                }
            }
            // what this block added sits at `depth`, in Notion's block color
            let color = d["color"].as_str().unwrap_or("default");
            for blk in out.iter_mut().skip(start) {
                if !blk.props.is_object() {
                    blk.props = json!({});
                }
                set_indent(&mut blk.props, depth);
                if color != "default" && blk.kind != "callout" && blk.kind != "code" {
                    blk.props["color"] = json!(color);
                }
            }
            if let (Some(cd), true) = (child_depth, has_children || children_of != id) {
                let mut kids = self.list(&children_of).await?;
                if kids.is_empty() && children_of != id && has_children {
                    // the original isn't shared with the connection: use what the copy shows
                    kids = self.list(&id).await?;
                }
                for c in kids {
                    self.block(&c, out, pid, child_pos, files, cd).await?;
                }
            }
            Ok(())
        })
    }

    /// The first view of a data source (what Notion opens it with) and how many it has.
    /// Views are optional: anything unexpected just means "no view".
    async fn first_view(&mut self, ds_id: &str) -> (Value, usize) {
        let refs = match self
            .c
            .all(Method::GET, &format!("/views?data_source_id={ds_id}"), Value::Null, 100)
            .await
        {
            Ok((r, _)) => r,
            Err(_) => return (Value::Null, 0),
        };
        let Some(first) = refs.first().and_then(|v| v["id"].as_str()) else {
            return (Value::Null, 0);
        };
        match self.c.get(&format!("/views/{first}")).await {
            Ok(v) => (v, refs.len()),
            Err(_) => (Value::Null, refs.len()),
        }
    }

    async fn media(
        &mut self,
        ty: &str,
        id: &str,
        d: &Value,
        files: &mut HashMap<String, ImportFile>,
    ) -> Option<ImportBlock> {
        let caption = plain(&d["caption"]);
        let hosted =
            d["type"].as_str() == Some("file") || d["type"].as_str() == Some("file_upload");
        let url = d["file"]["url"]
            .as_str()
            .or_else(|| d["external"]["url"].as_str())
            .unwrap_or("")
            .to_string();
        if url.is_empty() {
            return None;
        }
        if !hosted {
            // external URLs stay links: Codex shows the image or embed from its source
            return Some(match ty {
                "image" => ImportBlock::new("image", "")
                    .with_props(json!({ "url": url, "caption": caption })),
                _ => ImportBlock::new("embed", "").with_props(json!({ "url": url })),
            });
        }
        let ok_scheme =
            url.starts_with("https://") || (self.allow_http && url.starts_with("http://"));
        let name = d["name"]
            .as_str()
            .map(String::from)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| file_name_from_url(&url));
        let key = format!("file:{id}");
        let bytes = if ok_scheme {
            self.download(&url).await
        } else {
            None
        };
        let Some(bytes) = bytes else {
            self.failed_files.push(name);
            return None;
        };
        let mime = mime_guess::from_path(&name)
            .first_or_octet_stream()
            .to_string();
        let kind = match ty {
            "image" => "image",
            "video" if mime.starts_with("video/") => "video",
            _ => "file",
        };
        files.insert(
            key.clone(),
            ImportFile {
                name: name.clone(),
                mime,
                bytes,
            },
        );
        let props = match kind {
            "image" => json!({ "caption": caption }),
            "video" => json!({ "name": name }),
            _ => json!({}),
        };
        Some(ImportBlock {
            kind: kind.into(),
            text: String::new(),
            props,
            file: Some(key),
        })
    }

    async fn download(&mut self, url: &str) -> Option<Vec<u8>> {
        // signed file URLs must not get the Notion token
        let mut res = self.c.http.get(url).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        let mut buf = vec![];
        while let Ok(Some(chunk)) = res.chunk().await {
            buf.extend_from_slice(&chunk);
            if buf.len() > MAX_FILE {
                return None;
            }
        }
        Some(buf)
    }
}

fn file_name_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("file");
    let name = percent_encoding::percent_decode_str(last).decode_utf8_lossy().to_string();
    if name.is_empty() {
        "file".into()
    } else {
        name
    }
}

/// Codex has table, board and cards views; Notion's other layouts open as a table.
fn codex_view(notion: &str) -> &'static str {
    match notion {
        "board" => "board",
        "gallery" => "cards",
        _ => "table",
    }
}

fn prop_name_by_id(ds: &Value, prop_id: &str) -> Option<String> {
    ds["properties"]
        .as_object()?
        .iter()
        .find(|(_, p)| p["id"].as_str() == Some(prop_id))
        .map(|(n, _)| n.clone())
}

/// Columns in the order of Notion's view: the title first, then the visible properties as
/// the view lists them, then hidden ones (Codex has no per-view hiding), then any the view
/// doesn't mention, in the order Notion returned them.
fn order_columns(cols: &mut [(String, String)], ds: &Value, view: &Value) {
    let Some(order) = view["configuration"]["properties"].as_array() else { return };
    let rank: HashMap<String, (u8, usize)> = order
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let name = prop_name_by_id(ds, p["property_id"].as_str()?)?;
            let hidden = !p["visible"].as_bool().unwrap_or(true);
            Some((name, (hidden as u8, i)))
        })
        .collect();
    cols.sort_by_key(|(name, kind)| {
        if kind == "title" {
            (0, 0, 0)
        } else {
            match rank.get(name) {
                Some((h, i)) => (1, *h, *i),
                None => (1, 2, 0),
            }
        }
    });
}

fn tone(color: &str) -> &'static str {
    let c = color.trim_end_matches("_background");
    match c {
        "red" | "pink" => "danger",
        "yellow" | "orange" | "brown" => "warning",
        "green" => "success",
        _ => "info",
    }
}

fn codex_kind(notion: &str) -> &'static str {
    match notion {
        "title" => "title",
        "number" => "number",
        "select" | "status" => "select",
        "multi_select" => "multi",
        "date" | "created_time" | "last_edited_time" => "date",
        "checkbox" => "checkbox",
        "url" => "url",
        _ => "text",
    }
}

/// A property value as text, in the shape `write_tree` expects for its Codex type.
fn prop_text(p: &Value) -> String {
    let ty = p["type"].as_str().unwrap_or("");
    let v = &p[ty];
    let names = |arr: &Value| arr.as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    match ty {
        "title" | "rich_text" => plain(v),
        "number" => v.as_f64().map(|n| if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { n.to_string() }).unwrap_or_default(),
        "select" | "status" => v["name"].as_str().unwrap_or("").to_string(),
        "multi_select" => names(v),
        "date" => v["start"].as_str().unwrap_or("").to_string(),
        "checkbox" => if v.as_bool().unwrap_or(false) { "Yes" } else { "No" }.into(),
        "url" | "email" | "phone_number" | "created_time" | "last_edited_time" => v.as_str().unwrap_or("").to_string(),
        "people" => names(v),
        "created_by" | "last_edited_by" => v["name"].as_str().unwrap_or("").to_string(),
        "files" => v.as_array().map(|a| a.iter().filter_map(|f| f["name"].as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
        "formula" => {
            let ft = v["type"].as_str().unwrap_or("");
            match ft {
                "string" => v["string"].as_str().unwrap_or("").to_string(),
                "number" => v["number"].as_f64().map(|n| n.to_string()).unwrap_or_default(),
                "boolean" => if v["boolean"].as_bool().unwrap_or(false) { "Yes" } else { "No" }.into(),
                "date" => v["date"]["start"].as_str().unwrap_or("").to_string(),
                _ => String::new(),
            }
        }
        "unique_id" => match (v["prefix"].as_str(), v["number"].as_i64()) {
            (Some(p), Some(n)) => format!("{p}-{n}"),
            (None, Some(n)) => n.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn page_title(page: &Value) -> String {
    if let Some(props) = page["properties"].as_object() {
        for p in props.values() {
            if p["type"] == "title" {
                let t = plain(&p["title"]);
                return if t.is_empty() { "Untitled".into() } else { t };
            }
        }
    }
    "Untitled".into()
}

fn emoji(v: &Value) -> String {
    v["icon"]["emoji"].as_str().unwrap_or("").to_string()
}

/// Rich text as plain text.
fn plain(arr: &Value) -> String {
    arr.as_array().map(|a| a.iter().filter_map(|t| t["plain_text"].as_str()).collect::<String>()).unwrap_or_default()
}

/// Rich text as the inline HTML blocks store, with links to Notion pages pointing at
/// the import (`codex-import:<id>`).
fn rich(arr: &Value) -> String {
    let Some(items) = arr.as_array() else { return String::new() };
    let mut out = String::new();
    for t in items {
        let ty = t["type"].as_str().unwrap_or("text");
        let raw = t["plain_text"].as_str().unwrap_or("");
        let mut link: Option<String> = None;
        let mut html = match ty {
            "equation" => format!("<code>{}</code>", escape_html(t["equation"]["expression"].as_str().unwrap_or(raw))),
            "mention" => {
                let m = &t["mention"];
                match m["type"].as_str() {
                    Some("page") => link = m["page"]["id"].as_str().map(|id| format!("{LINK_PREFIX}{}", norm(id))),
                    Some("database") => link = m["database"]["id"].as_str().map(|id| format!("{LINK_PREFIX}{}", norm(id))),
                    Some("link_preview") | Some("link_mention") => link = t["href"].as_str().map(String::from),
                    _ => {}
                }
                escape_html(raw)
            }
            _ => escape_html(raw).replace('\n', "<br>"),
        };
        if link.is_none() {
            link = t["text"]["link"]["url"].as_str().or_else(|| t["href"].as_str()).map(String::from);
        }
        let a = &t["annotations"];
        if a["code"].as_bool().unwrap_or(false) && ty != "equation" {
            html = format!("<code>{html}</code>");
        }
        for (flag, tag) in [("bold", "b"), ("italic", "i"), ("strikethrough", "s"), ("underline", "u")] {
            if a[flag].as_bool().unwrap_or(false) {
                html = format!("<{tag}>{html}</{tag}>");
            }
        }
        // Notion colors: "red" is a text color, "red_background" a highlight
        match a["color"].as_str().unwrap_or("default") {
            "default" => {}
            c => match c.strip_suffix("_background") {
                Some(bg) => html = format!("<mark data-color=\"{bg}\">{html}</mark>"),
                None => html = format!("<span data-color=\"{c}\">{html}</span>"),
            },
        }
        if let Some(l) = link {
            let href = if l.starts_with(LINK_PREFIX) {
                Some(l)
            } else if let Some(id) = notion_link_id(&l) {
                Some(format!("{LINK_PREFIX}{id}"))
            } else if l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:") {
                Some(l)
            } else {
                None
            };
            if let Some(h) = href {
                html = format!("<a href=\"{}\">{html}</a>", escape_html(&h));
            }
        }
        out.push_str(&html);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Request, http::StatusCode, response::IntoResponse, Router};
    use rusqlite::params;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const HOME: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const CHILD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const DB: &str = "cccccccccccccccccccccccccccccccc";
    const DS: &str = "dddddddddddddddddddddddddddddddd";
    const ROW1: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const ROW2: &str = "ffffffffffffffffffffffffffffffff";
    const TABLE: &str = "11111111111111111111111111111111";
    const TOGGLE: &str = "22222222222222222222222222222222";
    const IMG: &str = "33333333333333333333333333333333";
    const SECRET: &str = "44444444444444444444444444444444";
    const P2: &str = "55555555555555555555555555555555";
    const P10: &str = "66666666666666666666666666666666";
    const LAYOUT: &str = "77777777777777777777777777777777";
    const SYNC_ORIG: &str = "88888888888888888888888888888888";
    const SYNC_COPY: &str = "99999999999999999999999999999999";
    const VIEW1: &str = "abababababababababababababababab";
    const VIEW2: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";

    fn txt(s: &str) -> Value {
        json!([{ "type": "text", "plain_text": s, "text": { "content": s, "link": null }, "annotations": {} }])
    }
    fn blk(id: &str, ty: &str, data: Value, children: bool) -> Value {
        json!({ "object": "block", "id": id, "type": ty, ty: data, "has_children": children })
    }
    fn list(results: Vec<Value>) -> Value {
        json!({ "object": "list", "results": results, "has_more": false, "next_cursor": null })
    }
    fn page_obj(id: &str, title: &str, parent: Value) -> Value {
        json!({ "object": "page", "id": id, "icon": { "type": "emoji", "emoji": "🏠" }, "parent": parent,
                "properties": { "title": { "type": "title", "title": txt(title) } } })
    }

    async fn mock(base: String, fail: Arc<AtomicBool>, req: Request) -> axum::response::Response {
        if req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            != Some("Bearer good-token")
            && !req.uri().path().starts_with("/files/")
        {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({ "message": "API token is invalid." })),
            )
                .into_response();
        }
        assert!(
            req.uri().path().starts_with("/files/")
                || req.headers().get("notion-version").is_some()
        );
        let path = req.uri().path().trim_start_matches("/v1").to_string();
        let query = req.uri().query().unwrap_or("").to_string();
        let body: Value = axum::body::to_bytes(req.into_body(), 1 << 20)
            .await
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        let row = |id: &str, title: &str, status: &str, done: bool, pts: f64| {
            json!({ "object": "page", "id": id, "parent": { "type": "data_source_id", "data_source_id": DS },
                "properties": {
                    "Name": { "type": "title", "title": txt(title) },
                    "Status": { "type": "status", "status": { "name": status } },
                    "Done": { "type": "checkbox", "checkbox": done },
                    "Due": { "type": "date", "date": { "start": "2026-01-05" } },
                    "Points": { "type": "number", "number": pts },
                    "Related": { "type": "relation", "relation": [] }
                } })
        };
        if fail.load(Ordering::SeqCst) && path == format!("/blocks/{CHILD}/children") {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({ "message": "Simulated failure" })),
            )
                .into_response();
        }
        let v = match path.as_str() {
            "/search" => list(vec![
                page_obj(
                    HOME,
                    "Home",
                    json!({ "type": "workspace", "workspace": true }),
                ),
                page_obj(
                    CHILD,
                    "Child",
                    json!({ "type": "page_id", "page_id": HOME }),
                ),
                row(ROW1, "Row one", "Done", true, 3.0),
                json!({ "object": "data_source", "id": DS, "title": txt("Tasks"), "parent": { "type": "database_id", "database_id": DB },
                        "database_parent": { "type": "page_id", "page_id": HOME } }),
            ]),
            p if p == format!("/pages/{HOME}") => {
                page_obj(HOME, "Home", json!({ "type": "workspace" }))
            }
            p if p == format!("/pages/{CHILD}") => page_obj(
                CHILD,
                "Child",
                json!({ "type": "page_id", "page_id": HOME }),
            ),
            p if p == format!("/pages/{P2}") => {
                page_obj(P2, "2 Early", json!({ "type": "workspace" }))
            }
            p if p == format!("/pages/{P10}") => {
                page_obj(P10, "10 Later", json!({ "type": "workspace" }))
            }
            p if p == format!("/blocks/{P2}/children")
                || p == format!("/blocks/{P10}/children") =>
            {
                list(vec![])
            }
            p if p == format!("/pages/{SECRET}") => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": "not shared" })),
                )
                    .into_response()
            }
            p if p == format!("/blocks/{HOME}/children") => list(vec![
                blk(
                    "01",
                    "paragraph",
                    json!({ "rich_text": [
                    { "type": "text", "plain_text": "Hello ", "text": { "content": "Hello " }, "annotations": { "bold": true } },
                    { "type": "mention", "plain_text": "Child", "mention": { "type": "page", "page": { "id": CHILD } }, "annotations": {} },
                    { "type": "text", "plain_text": " and ", "text": { "content": " and " }, "annotations": {} },
                    { "type": "text", "plain_text": "secret", "text": { "content": "secret", "link": { "url": format!("/{SECRET}") } }, "annotations": {} },
                    { "type": "text", "plain_text": " site", "text": { "content": " site", "link": { "url": "https://example.com" } }, "annotations": { "italic": true } }
                ] }),
                    false,
                ),
                blk(
                    "02",
                    "heading_2",
                    json!({ "rich_text": txt("Section") }),
                    false,
                ),
                blk(
                    "03",
                    "to_do",
                    json!({ "rich_text": txt("Task"), "checked": true }),
                    false,
                ),
                blk(
                    "04",
                    "callout",
                    json!({ "rich_text": txt("Careful"), "icon": { "type": "emoji", "emoji": "⚠️" }, "color": "red_background" }),
                    false,
                ),
                blk(
                    "05",
                    "code",
                    json!({ "rich_text": txt("let x = 1 < 2;"), "language": "rust" }),
                    false,
                ),
                blk(
                    IMG,
                    "image",
                    json!({ "type": "file", "file": { "url": format!("{base}/files/pic.png?X-Amz=1") }, "caption": txt("A picture") }),
                    false,
                ),
                blk(
                    TABLE,
                    "table",
                    json!({ "table_width": 2, "has_column_header": true }),
                    true,
                ),
                blk(TOGGLE, "toggle", json!({ "rich_text": txt("More") }), true),
                blk(CHILD, "child_page", json!({ "title": "Child" }), true),
                blk(DB, "child_database", json!({ "title": "Tasks" }), false),
                blk(
                    "06",
                    "link_to_page",
                    json!({ "type": "page_id", "page_id": CHILD }),
                    false,
                ),
                blk("07", "table_of_contents", json!({}), false),
                blk("08", "some_future_block", json!({}), false),
                blk("09", "paragraph", json!({ "rich_text": [] }), false),
            ]),
            p if p == format!("/blocks/{TABLE}/children") => list(vec![
                blk(
                    "t1",
                    "table_row",
                    json!({ "cells": [txt("Tool"), txt("Owner")] }),
                    false,
                ),
                blk(
                    "t2",
                    "table_row",
                    json!({ "cells": [txt("Slack"), txt("Ops")] }),
                    false,
                ),
            ]),
            p if p == format!("/blocks/{TOGGLE}/children") => list(vec![blk(
                "10",
                "paragraph",
                json!({ "rich_text": txt("Hidden text") }),
                false,
            )]),
            p if p == format!("/blocks/{CHILD}/children") => list(vec![blk(
                "11",
                "paragraph",
                json!({ "rich_text": txt("Child body") }),
                false,
            )]),
            p if p == format!("/databases/{DB}") => {
                json!({ "object": "database", "id": DB, "title": txt("Tasks"), "data_sources": [{ "id": DS, "name": "Tasks" }] })
            }
            p if p == format!("/data_sources/{DS}") => {
                json!({ "object": "data_source", "id": DS, "title": txt("Tasks"), "properties": {
                "Done": { "id": "d1", "type": "checkbox" }, "Due": { "id": "d2", "type": "date" }, "Name": { "id": "title", "type": "title" },
                "Points": { "id": "p1", "type": "number" }, "Related": { "id": "r1", "type": "relation" }, "Status": { "id": "s1", "type": "status" } } })
            }
            // the view sorts by Points, ascending
            p if p == format!("/data_sources/{DS}/query") => {
                if body["sorts"][0]["property"] == "Points" {
                    list(vec![
                        row(ROW2, "Row two", "To do", false, 1.5),
                        row(ROW1, "Row one", "Done", true, 3.0),
                    ])
                } else {
                    list(vec![
                        row(ROW1, "Row one", "Done", true, 3.0),
                        row(ROW2, "Row two", "To do", false, 1.5),
                    ])
                }
            }
            "/views" if query.contains(&format!("data_source_id={DS}")) => list(vec![
                json!({ "object": "view", "id": VIEW1 }),
                json!({ "object": "view", "id": VIEW2 }),
            ]),
            "/views" => list(vec![]),
            p if p == format!("/views/{VIEW1}") => json!({
                "object": "view", "id": VIEW1, "name": "By status", "type": "board", "data_source_id": DS,
                "sorts": [{ "property": "Points", "direction": "ascending" }],
                "configuration": {
                    "properties": [
                        { "property_id": "p1", "visible": true },
                        { "property_id": "s1", "visible": true },
                        { "property_id": "d1", "visible": false }
                    ],
                    "group_by": { "type": "status", "property_id": "s1", "group_by": "group" }
                }
            }),
            p if p == format!("/pages/{LAYOUT}") => {
                page_obj(LAYOUT, "Layout", json!({ "type": "workspace" }))
            }
            p if p == format!("/blocks/{LAYOUT}/children") => list(vec![
                blk("a1", "toggle", json!({ "rich_text": txt("Toggle") }), true),
                blk("a2", "heading_2", json!({ "rich_text": txt("Toggle heading"), "is_toggleable": true }), true),
                blk("a3", "column_list", json!({}), true),
                blk("a4", "callout", json!({ "rich_text": txt("Note"), "icon": { "type": "emoji", "emoji": "📌" }, "color": "gray_background" }), true),
                blk("a5", "numbered_list_item", json!({ "rich_text": txt("One") }), true),
                blk(SYNC_ORIG, "synced_block", json!({ "synced_from": null }), true),
                blk(SYNC_COPY, "synced_block", json!({ "synced_from": { "type": "block_id", "block_id": SYNC_ORIG } }), true),
                blk("a6", "paragraph", json!({ "color": "blue_background", "rich_text": [
                    { "type": "text", "plain_text": "Red", "text": { "content": "Red" }, "annotations": { "color": "red" } },
                    { "type": "text", "plain_text": " marked", "text": { "content": " marked" }, "annotations": { "color": "yellow_background" } }
                ] }), false),
                blk("a7", "heading_4", json!({ "rich_text": txt("Small heading") }), false),
            ]),
            "/blocks/a1/children" => list(vec![
                blk("b1", "paragraph", json!({ "rich_text": txt("Inside toggle") }), false),
                blk("b2", "bulleted_list_item", json!({ "rich_text": txt("Nested bullet") }), true),
            ]),
            "/blocks/b2/children" => list(vec![blk("b3", "bulleted_list_item", json!({ "rich_text": txt("Deeper") }), false)]),
            "/blocks/a2/children" => list(vec![blk("b4", "paragraph", json!({ "rich_text": txt("Under heading") }), false)]),
            "/blocks/a3/children" => list(vec![
                blk("c1", "column", json!({ "width_ratio": 0.3 }), true),
                // Notion doesn't promise `has_children` on columns
                blk("c2", "column", json!({ "width_ratio": 0.7 }), false),
            ]),
            "/blocks/c1/children" => list(vec![blk("c3", "paragraph", json!({ "rich_text": txt("Left") }), false)]),
            "/blocks/c2/children" => list(vec![
                blk("c4", "paragraph", json!({ "rich_text": txt("Right") }), false),
                blk("c5", "quote", json!({ "rich_text": txt("Quoted") }), false),
            ]),
            "/blocks/a4/children" => list(vec![blk("b5", "paragraph", json!({ "rich_text": txt("Callout body") }), false)]),
            "/blocks/a5/children" => list(vec![blk("b6", "numbered_list_item", json!({ "rich_text": txt("One A") }), false)]),
            p if p == format!("/blocks/{SYNC_ORIG}/children") => {
                list(vec![blk("b7", "paragraph", json!({ "rich_text": txt("Synced text") }), false)])
            }
            p if p == format!("/blocks/{ROW1}/children") => list(vec![]),
            p if p == format!("/blocks/{ROW2}/children") => list(vec![blk(
                "12",
                "paragraph",
                json!({ "rich_text": txt("Row notes") }),
                false,
            )]),
            "/files/pic.png" => {
                return ([("content-type", "image/png")], b"\x89PNG-bytes".to_vec()).into_response()
            }
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": format!("no mock for {path}") })),
                )
                    .into_response()
            }
        };
        axum::Json(v).into_response()
    }

    async fn serve() -> (String, Arc<AtomicBool>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let b2 = base.clone();
        let fail = Arc::new(AtomicBool::new(false));
        let f2 = fail.clone();
        let app = Router::new().fallback(move |req: Request| mock(b2.clone(), f2.clone(), req));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, fail)
    }

    struct Env {
        st: crate::S,
        user: codex_core::User,
        api: String,
        fail: Arc<AtomicBool>,
        http: reqwest::Client,
    }

    async fn env() -> Env {
        let (base, fail) = serve().await;
        let dir = std::env::temp_dir().join(format!("codex-napi-{}", crate::db::token()));
        let st = crate::build_state(crate::Config::for_tests(dir)).unwrap();
        let user = codex_core::User {
            id: "u1".into(),
            name: "Kim".into(),
            ..Default::default()
        };
        st.db()
            .execute("INSERT INTO users(id,email,name,handle,color,created_at) VALUES('u1','k@x','Kim','kim','#000',0)", [])
            .unwrap();
        Env {
            st,
            user,
            api: format!("{base}/v1"),
            fail,
            http: reqwest::Client::new(),
        }
    }

    impl Env {
        fn space(&self, key: &str) -> String {
            let id = format!("space-{key}");
            self.st
                .db()
                .execute(
                    "INSERT INTO spaces(id,key,name,created_at) VALUES(?1,?2,?2,0)",
                    params![id, key],
                )
                .unwrap();
            id
        }
        async fn run(
            &self,
            space: &str,
            items: &[RemoteItem],
            progress: Option<Progress>,
        ) -> Result<ImportReport, (String, ImportReport)> {
            self.run_with(space, items, progress, false).await
        }

        async fn run_with(
            &self,
            space: &str,
            items: &[RemoteItem],
            progress: Option<Progress>,
            refresh: bool,
        ) -> Result<ImportReport, (String, ImportReport)> {
            let sink = Sink::new(
                self.st.clone(),
                self.user.clone(),
                space.into(),
                "notion-api",
                "Notion".into(),
                true,
            );
            import_with(
                sink,
                &self.http,
                &self.api,
                "good-token",
                items,
                progress,
                None,
                refresh,
            )
            .await
        }
        fn q<T: rusqlite::types::FromSql>(&self, sql: &str, args: impl rusqlite::Params) -> T {
            self.st.db().query_row(sql, args, |r| r.get(0)).unwrap()
        }
        fn page(&self, space: &str, title: &str) -> String {
            self.q(
                "SELECT id FROM pages WHERE space_id=?1 AND title=?2",
                params![space, title],
            )
        }
        fn count(&self, space: &str) -> i64 {
            self.q("SELECT COUNT(*) FROM pages WHERE space_id=?1", [space])
        }
        fn texts(&self, page: &str) -> Vec<String> {
            let conn = self.st.db();
            let mut q = conn
                .prepare("SELECT text FROM blocks WHERE page_id=?1 AND deleted=0 ORDER BY pos")
                .unwrap();
            let v = q
                .query_map([page], |r| r.get(0))
                .unwrap()
                .flatten()
                .collect();
            v
        }
    }

    fn item(id: &str, title: &str, parent: Option<&str>) -> RemoteItem {
        RemoteItem {
            id: id.into(),
            title: title.into(),
            kind: "page".into(),
            parent_id: parent.map(String::from),
            ..Default::default()
        }
    }

    fn all_items() -> Vec<RemoteItem> {
        vec![
            item(HOME, "Home", None),
            item(CHILD, "Child", Some(HOME)), // chosen too ("Select all"): stays under Home
            item(P10, "10 Later", None),
            item(P2, "2 Early", None),
            item(SECRET, "Secret", None),
        ]
    }

    #[tokio::test]
    async fn lists() {
        let e = env().await;
        let err = list_with(&e.http, &e.api, "bad-token").await.unwrap_err();
        assert!(err.contains("didn't accept this token"));
        let items = list_with(&e.http, &e.api, "good-token").await.unwrap();
        let summary: Vec<(String, String, Option<String>)> = items
            .iter()
            .map(|i| (i.title.clone(), i.kind.clone(), i.parent_id.clone()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Home".into(), "page".into(), None),
                ("Child".into(), "page".into(), Some(HOME.into())),
                ("Tasks".into(), "database".into(), Some(HOME.into())),
            ]
        );
    }

    #[tokio::test]
    async fn imports_into_the_space() {
        let e = env().await;
        let sp = e.space("A");
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        let progress: Progress = Arc::new(move |_, t| seen2.lock().unwrap().push(t.to_string()));
        let r = e.run(&sp, &all_items(), Some(progress)).await.unwrap();
        assert!(seen.lock().unwrap().contains(&"Home".to_string()));
        // Home, Child, 2 Early, 10 Later, Row two (has a body) + the Tasks database
        assert_eq!(
            (r.pages, r.databases, r.rows, r.files, r.skipped),
            (5, 1, 2, 1, 0),
            "{r:?}"
        );
        assert_eq!(e.count(&sp), 6);
        assert!(
            r.warnings.iter().any(|w| w.contains("weren't shared")),
            "{:?}",
            r.warnings
        );
        assert!(
            r.warnings.iter().any(|w| w.contains("doesn't support")),
            "{:?}",
            r.warnings
        );

        // top level sorted by title, numbers as numbers; subpages in Notion's order
        let (home, child, tasks) = (
            e.page(&sp, "Home"),
            e.page(&sp, "Child"),
            e.page(&sp, "Tasks"),
        );
        let (early, later) = (e.page(&sp, "2 Early"), e.page(&sp, "10 Later"));
        assert_eq!(r.root_ids, vec![early.clone(), later.clone(), home.clone()]);
        let pos = |id: &str| -> f64 { e.q("SELECT pos FROM pages WHERE id=?1", [id]) };
        assert!(pos(&early) < pos(&later) && pos(&later) < pos(&home));
        assert!(pos(&child) < pos(&tasks));
        let parent =
            |id: &str| -> Option<String> { e.q("SELECT parent_id FROM pages WHERE id=?1", [id]) };
        assert_eq!(parent(&child).as_deref(), Some(home.as_str()));
        assert_eq!(parent(&tasks).as_deref(), Some(home.as_str()));
        assert_eq!(
            e.q::<i64>("SELECT COUNT(*) FROM db_rows WHERE db_id=?1", [&tasks]),
            2
        );

        let t = e.texts(&home);
        assert!(t[0].contains("<b>Hello </b>"), "{}", t[0]);
        assert!(
            t[0].contains(&format!("<a href=\"#/page/{child}\">Child</a>")),
            "{}",
            t[0]
        );
        assert!(
            t[0].contains(&format!("https://www.notion.so/{SECRET}")),
            "{}",
            t[0]
        );
        assert!(
            t.iter()
                .any(|x| x.contains(&format!("#/page/{child}")) && x.contains("↗ Child")),
            "{t:?}"
        );
        assert!(!t.iter().any(|x| x.contains("#/import/")), "{t:?}");
        assert_eq!(e.texts(&child), ["Child body"]);

        // running it again finds everything already imported
        let again = e.run(&sp, &all_items(), None).await.unwrap();
        assert_eq!(
            (again.pages, again.databases, again.rows, again.files),
            (0, 0, 0, 0),
            "{again:?}"
        );
        assert_eq!(again.skipped, 6, "{again:?}");
        assert_eq!(e.count(&sp), 6);
        assert_eq!(again.root_ids.len(), 3);
    }

    /// (kind, text, props) of a page's blocks, in order.
    fn blocks(e: &Env, page: &str) -> Vec<(String, String, Value)> {
        let conn = e.st.db();
        let mut q = conn
            .prepare("SELECT kind, text, props FROM blocks WHERE page_id=?1 AND deleted=0 ORDER BY pos")
            .unwrap();
        let v = q
            .query_map([page], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(Value::Null),
                ))
            })
            .unwrap()
            .flatten()
            .collect();
        v
    }

    #[tokio::test]
    async fn keeps_notion_layout() {
        let e = env().await;
        let sp = e.space("L");
        e.run(&sp, &[item(LAYOUT, "Layout", None)], None).await.unwrap();
        let page = e.page(&sp, "Layout");
        let got: Vec<(String, String, usize)> = blocks(&e, &page)
            .into_iter()
            .map(|(k, t, p)| (k, t, codex_core::outline::indent_of(&p)))
            .collect();
        let want: Vec<(&str, &str, usize)> = vec![
            ("toggle", "Toggle", 0),
            ("p", "Inside toggle", 1),
            ("bullet", "Nested bullet", 1),
            ("bullet", "Deeper", 2),
            ("h2", "Toggle heading", 0),
            ("p", "Under heading", 1),
            ("columns", "", 0),
            ("column", "", 1),
            ("p", "Left", 2),
            ("column", "", 1),
            ("p", "Right", 2),
            ("quote", "Quoted", 2),
            ("callout", "Note", 0),
            ("p", "Callout body", 1),
            ("numbered", "One", 0),
            ("numbered", "One A", 1),
            // synced blocks aren't drawn: their content sits on the page, in both places
            ("p", "Synced text", 0),
            ("p", "Synced text", 0),
        ];
        let head: Vec<(&str, &str, usize)> = got
            .iter()
            .take(want.len())
            .map(|(k, t, d)| (k.as_str(), t.as_str(), *d))
            .collect();
        assert_eq!(head, want);

        let all = blocks(&e, &page);
        let find = |text: &str| all.iter().find(|b| b.1.contains(text)).unwrap().clone();
        assert_eq!(find("Toggle heading").2["toggle"], json!(true));
        let ratios: Vec<Value> = all
            .iter()
            .filter(|b| b.0 == "column")
            .map(|b| b.2["ratio"].clone())
            .collect();
        assert_eq!(ratios, vec![json!(0.3), json!(0.7)]);
        assert_eq!(find("Note").2["emoji"], json!("📌"));
        // block and text colors
        let colored = find("Red");
        assert_eq!(colored.2["color"], json!("blue_background"));
        assert!(colored.1.contains("<span data-color=\"red\">Red</span>"), "{}", colored.1);
        assert!(colored.1.contains("<mark data-color=\"yellow\"> marked</mark>"), "{}", colored.1);
        assert_eq!(find("Small heading").0, "h3");
    }

    #[tokio::test]
    async fn databases_follow_their_first_view() {
        let e = env().await;
        let sp = e.space("V");
        let r = e.run(&sp, &[item(HOME, "Home", None)], None).await.unwrap();
        let tasks = e.page(&sp, "Tasks");
        // columns: title, then the view's visible properties in its order, then hidden ones,
        // then the rest in Notion's order
        let conn = e.st.db();
        let names: Vec<String> = conn
            .prepare("SELECT name FROM db_props WHERE db_id=?1 ORDER BY pos")
            .unwrap()
            .query_map([&tasks], |r| r.get(0))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(names, ["Name", "Points", "Status", "Done", "Due"]);
        // rows in the view's sort order
        let titles: Vec<String> = conn
            .prepare("SELECT vals FROM db_rows WHERE db_id=?1 ORDER BY pos")
            .unwrap()
            .query_map([&tasks], |r| r.get::<_, String>(0))
            .unwrap()
            .flatten()
            .collect();
        drop(conn);
        assert!(titles[0].contains("Row two") && titles[1].contains("Row one"), "{titles:?}");
        // opens as a board grouped by Status
        let view: String = e.q("SELECT json_extract(props,'$.view') FROM pages WHERE id=?1", [&tasks]);
        assert_eq!(view, "board");
        let group: String = e.q("SELECT json_extract(props,'$.group') FROM pages WHERE id=?1", [&tasks]);
        let status: String = e.q("SELECT id FROM db_props WHERE db_id=?1 AND name='Status'", [&tasks]);
        assert_eq!(group, status);
        assert!(r.warnings.iter().any(|w| w.contains("2 views")), "{:?}", r.warnings);
    }

    #[tokio::test]
    async fn refresh_rewrites_imported_pages() {
        let e = env().await;
        let sp = e.space("R");
        let items = [item(LAYOUT, "Layout", None)];
        e.run(&sp, &items, None).await.unwrap();
        let page = e.page(&sp, "Layout");
        let n = blocks(&e, &page).len();
        // an older import flattened everything: simulate it
        e.st.db()
            .execute("UPDATE blocks SET props='{}' WHERE page_id=?1", [&page])
            .unwrap();
        let skipped = e.run(&sp, &items, None).await.unwrap();
        assert_eq!((skipped.pages, skipped.skipped), (0, 1));
        assert!(blocks(&e, &page).iter().all(|b| codex_core::outline::indent_of(&b.2) == 0));

        let again = e.run_with(&sp, &items, None, true).await.unwrap();
        assert_eq!(again.pages, 1, "{again:?}");
        assert_eq!(e.count(&sp), 1);
        let b = blocks(&e, &page);
        assert_eq!(b.len(), n);
        assert!(b.iter().any(|b| codex_core::outline::indent_of(&b.2) == 2));
    }

    #[tokio::test]
    async fn subpages_chosen_as_top_level_go_under_their_parent() {
        let e = env().await;
        let parent =
            |id: &str| -> Option<String> { e.q("SELECT parent_id FROM pages WHERE id=?1", [id]) };
        // Notion's search didn't give Child's parent, so the picker showed it at the top
        // and "Select all" sent it on its own; it sorts (and imports) before Home
        let items = [item(HOME, "Home", None), item(CHILD, "Child", None)];
        let sp = e.space("O");
        let r = e.run(&sp, &items, None).await.unwrap();
        let (home, child) = (e.page(&sp, "Home"), e.page(&sp, "Child"));
        assert_eq!(parent(&child).as_deref(), Some(home.as_str()));
        assert_eq!(r.root_ids, vec![home.clone()]);
        assert_eq!(e.count(&sp), 4, "Home, Child, Tasks, Row two: no duplicates");
        assert!(e.texts(&home).iter().any(|t| t.contains("Child")), "Home links to Child");

        // an earlier run left it at the top: re-reading Home moves it under Home
        let sp = e.space("P");
        e.run(&sp, &[item(CHILD, "Child", None)], None).await.unwrap();
        let child = e.page(&sp, "Child");
        assert_eq!(parent(&child), None);
        e.run(&sp, &[item(HOME, "Home", None)], None).await.unwrap();
        let home = e.page(&sp, "Home");
        assert_eq!(parent(&child).as_deref(), Some(home.as_str()));
        assert_eq!(e.count(&sp), 4);
    }

    #[tokio::test]
    async fn archived_imports_are_read_again() {
        let e = env().await;
        let sp = e.space("A");
        let items = [item(LAYOUT, "Layout", None)];
        e.run(&sp, &items, None).await.unwrap();
        let old = e.page(&sp, "Layout");
        // an older import flattened everything; then the user archived it
        e.st.db()
            .execute("UPDATE blocks SET props='{}' WHERE page_id=?1", [&old])
            .unwrap();
        crate::api_pages::archive_tree(&e.st.db(), &old, true).unwrap();

        let r = e.run(&sp, &items, None).await.unwrap();
        assert_eq!((r.pages, r.skipped), (1, 0), "{r:?}");
        let new: String = e.q(
            "SELECT id FROM pages WHERE space_id=?1 AND title='Layout' AND archived=0",
            [&sp],
        );
        assert_ne!(new, old);
        assert!(blocks(&e, &new).iter().any(|b| codex_core::outline::indent_of(&b.2) == 2));
        // the archived copy is left as it was
        assert_eq!(e.q::<i64>("SELECT archived FROM pages WHERE id=?1", [&old]), 1);
    }

    #[tokio::test]
    async fn resumes_after_a_failure() {
        let e = env().await;
        let sp = e.space("B");
        e.fail.store(true, Ordering::SeqCst);
        let (err, partial) = e.run(&sp, &all_items(), None).await.unwrap_err();
        assert!(err.contains("Simulated failure"), "{err}");
        assert!(partial.pages >= 1, "{partial:?}");
        let before = e.count(&sp);
        // the page that failed exists but isn't marked complete
        let child = e.page(&sp, "Child");
        assert_eq!(
            e.q::<i64>(
                "SELECT complete FROM import_links WHERE page_id=?1",
                [&child]
            ),
            0
        );

        e.fail.store(false, Ordering::SeqCst);
        let r = e.run(&sp, &all_items(), None).await.unwrap();
        assert_eq!(e.count(&sp), 6, "no duplicates after resuming");
        assert_eq!(e.texts(&child), ["Child body"]);
        // Home and Child were half-written: both are read again and counted again
        assert_eq!(r.pages + r.databases + before as usize, 8, "{r:?}");
        let home = e.page(&sp, "Home");
        assert!(e.texts(&home)[0].contains(&format!("#/page/{child}")));
    }

    #[tokio::test]
    async fn adopts_pages_from_an_older_import() {
        let e = env().await;
        let sp = e.space("C");
        // an import made before links were recorded: same title at the top level
        e.st.db()
            .execute(
                "INSERT INTO pages(id,space_id,parent_id,title,kind,pos,created_by,created_at,updated_by,updated_at) VALUES('old-home',?1,NULL,'Home','page',1024,'u1',0,'u1',0)",
                [&sp],
            )
            .unwrap();
        let r = e.run(&sp, &[item(HOME, "Home", None)], None).await.unwrap();
        assert_eq!(
            e.q::<i64>(
                "SELECT COUNT(*) FROM pages WHERE space_id=?1 AND title='Home'",
                [&sp]
            ),
            1
        );
        assert_eq!(r.root_ids, ["old-home"]);
        assert!(r.skipped >= 1);
        let child = e.page(&sp, "Child");
        assert_eq!(
            e.q::<Option<String>>("SELECT parent_id FROM pages WHERE id=?1", [&child])
                .as_deref(),
            Some("old-home")
        );
    }

    #[test]
    fn natural_order() {
        let mut v = vec![
            "4.10 Backup",
            "10 Later",
            "4.3 VPN",
            "2 Early",
            "Home",
            "4.2 Mail",
        ];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            [
                "2 Early",
                "4.2 Mail",
                "4.3 VPN",
                "4.10 Backup",
                "10 Later",
                "Home"
            ]
        );
    }

    #[test]
    fn link_ids() {
        assert_eq!(notion_link_id("https://www.notion.so/My-Page-0123456789abcdef0123456789abcdef?pvs=4").as_deref(), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(notion_link_id("/0123456789abcdef0123456789abcdef").as_deref(), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(notion_link_id("https://example.com/0123456789abcdef0123456789abcdef"), None);
        assert_eq!(norm("01234567-89ab-cdef-0123-456789ABCDEF"), "0123456789abcdef0123456789abcdef");
    }
}
