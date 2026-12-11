//! Notion importer that reads pages straight from the Notion API with an internal
//! connection's API token, for when an export isn't an option.
//!
//! Only content shared with the connection is visible (sharing a page shares its
//! subpages). Files hosted by Notion come back as signed URLs that expire after an hour,
//! so they are downloaded during the import, like the files in an export.

use super::{jobs::Progress, Content, ImportBlock, ImportFile, ImportTree, Node, Table, LINK_PREFIX};
use codex_core::text::escape_html;
use codex_core::{ImportSource, RemoteItem};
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
const MAX_PAGES: usize = 2000;
const MAX_ROWS: usize = 10_000;
/// Row pages whose body is read (one request each); the rest import as table rows only.
const MAX_ROW_BODIES: usize = 300;
const MAX_FILE: usize = 100 * 1024 * 1024;
const MAX_FILES_TOTAL: usize = 1024 * 1024 * 1024;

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

fn key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!("{LINK_PREFIX}([0-9a-f]{{32}})")).unwrap())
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

// ------------------------------------------------------------------ fetching

pub async fn fetch(http: &reqwest::Client, token: &str, items: &[RemoteItem], progress: Option<Progress>) -> Result<ImportTree, String> {
    fetch_with(http, &api_base(), token, items, progress).await
}

pub async fn fetch_with(
    http: &reqwest::Client,
    base: &str,
    token: &str,
    items: &[RemoteItem],
    progress: Option<Progress>,
) -> Result<ImportTree, String> {
    let mut b = Builder {
        c: Client { http, base: base.into(), token: token.into(), last: None },
        allow_http: base != API_BASE,
        visited: HashSet::new(),
        tree: ImportTree::default(),
        files_total: 0,
        pages: 0,
        row_bodies: 0,
        missing: 0,
        unsupported: 0,
        page_cap_hit: false,
        progress,
        read: 0,
        row_body_cap_hit: false,
    };
    for it in items {
        let node = if it.kind == "database" { b.data_source(norm(&it.id), it.title.clone()).await? } else { b.page(norm(&it.id)).await? };
        match node {
            Some(n) => b.tree.roots.push(n),
            None if !b.visited.contains(&norm(&it.id)) => b.missing += 1,
            None => {}
        }
    }
    b.finish()
}

struct Builder<'a> {
    c: Client<'a>,
    allow_http: bool,
    visited: HashSet<String>,
    tree: ImportTree,
    files_total: usize,
    pages: usize,
    row_bodies: usize,
    missing: usize,
    unsupported: usize,
    page_cap_hit: bool,
    row_body_cap_hit: bool,
    progress: Option<Progress>,
    /// Pages, rows and databases read so far, for progress.
    read: usize,
}

type Blocks = (Vec<ImportBlock>, Vec<Node>);

impl<'a> Builder<'a> {
    fn tick(&mut self, title: &str) {
        self.read += 1;
        if let Some(p) = &self.progress {
            p(self.read, title);
        }
    }

    fn finish(mut self) -> Result<ImportTree, String> {
        if self.tree.roots.is_empty() {
            return Err("Notion didn't return any of the chosen pages. Make sure they're shared with your connection.".into());
        }
        // Links to pages that weren't imported go back to Notion; link-to-page blocks get titles.
        let mut known: HashMap<String, String> = HashMap::new();
        fn walk(n: &Node, known: &mut HashMap<String, String>) {
            known.insert(n.key.clone(), n.title.clone());
            n.children.iter().for_each(|c| walk(c, known));
        }
        self.tree.roots.iter().for_each(|n| walk(n, &mut known));
        for (a, t) in &self.tree.aliases {
            if let Some(title) = known.get(t).cloned() {
                known.entry(a.clone()).or_insert(title);
            }
        }
        fn fix(n: &mut Node, known: &HashMap<String, String>) {
            if let Content::Page(blocks) = &mut n.content {
                for b in blocks.iter_mut() {
                    if let Some(id) = b.props.get("link_to_page").and_then(|v| v.as_str()).map(String::from) {
                        let title = known.get(&id).cloned().unwrap_or_else(|| "Linked Notion page".into());
                        b.text = format!("<a href=\"{LINK_PREFIX}{id}\">↗ {}</a>", escape_html(&title));
                        b.props = json!({});
                    }
                    if b.text.contains(LINK_PREFIX) {
                        b.text = key_re()
                            .replace_all(&b.text, |c: &regex::Captures| {
                                if known.contains_key(&c[1]) {
                                    c[0].to_string()
                                } else {
                                    format!("https://www.notion.so/{}", &c[1])
                                }
                            })
                            .to_string();
                    }
                }
            }
            n.children.iter_mut().for_each(|c| fix(c, known));
        }
        self.tree.roots.iter_mut().for_each(|n| fix(n, &known));
        if self.missing > 0 {
            self.tree.warnings.push(format!("{} item(s) weren't shared with the connection or no longer exist, and were skipped.", self.missing));
        }
        if self.page_cap_hit {
            self.tree.warnings.push(format!("Stopped after {MAX_PAGES} pages. Import the rest in a second run."));
        }
        if self.row_body_cap_hit {
            self.tree.warnings.push(format!(
                "Only the first {MAX_ROW_BODIES} database rows had their page content read; the other rows were imported as table rows only."
            ));
        }
        if self.unsupported > 0 {
            self.tree.warnings.push(format!("{} block(s) of a type Codex doesn't support were skipped.", self.unsupported));
        }
        Ok(self.tree)
    }

    fn page(&mut self, id: String) -> BoxFuture<'_, Result<Option<Node>, String>> {
        Box::pin(async move {
            if !self.visited.insert(id.clone()) {
                return Ok(None);
            }
            if self.pages >= MAX_PAGES {
                self.page_cap_hit = true;
                return Ok(None);
            }
            let page = match self.c.get(&format!("/pages/{id}")).await {
                Ok(p) => p,
                Err(ApiErr::NotFound) => {
                    self.missing += 1;
                    return Ok(None);
                }
                Err(e) => return Err(fatal(e)),
            };
            if page["in_trash"].as_bool().unwrap_or(false) || page["archived"].as_bool().unwrap_or(false) {
                return Ok(None);
            }
            self.pages += 1;
            self.tick(&page_title(&page));
            let (blocks, children) = self.children(id.clone()).await?;
            Ok(Some(Node { key: id, title: page_title(&page), icon: emoji(&page), content: Content::Page(blocks), children }))
        })
    }

    /// A database (container) from a child_database block: each of its data sources.
    fn database(&mut self, id: String) -> BoxFuture<'_, Result<Vec<Node>, String>> {
        Box::pin(async move {
            let db = match self.c.get(&format!("/databases/{id}")).await {
                Ok(d) => d,
                Err(ApiErr::NotFound) => {
                    self.missing += 1;
                    return Ok(vec![]);
                }
                Err(e) => return Err(fatal(e)),
            };
            let db_title = plain(&db["title"]);
            let sources = db["data_sources"].as_array().cloned().unwrap_or_default();
            let mut out = vec![];
            for s in &sources {
                let sid = norm(s["id"].as_str().unwrap_or(""));
                let name = s["name"].as_str().unwrap_or("").to_string();
                let title = if sources.len() == 1 || name.is_empty() { db_title.clone() } else { name };
                if let Some(mut n) = self.data_source(sid.clone(), title).await? {
                    if n.icon.is_empty() {
                        n.icon = emoji(&db);
                    }
                    self.tree.aliases.entry(id.clone()).or_insert(sid);
                    out.push(n);
                }
            }
            Ok(out)
        })
    }

    fn data_source(&mut self, id: String, fallback_title: String) -> BoxFuture<'_, Result<Option<Node>, String>> {
        Box::pin(async move {
            if !self.visited.insert(id.clone()) {
                return Ok(None);
            }
            let ds = match self.c.get(&format!("/data_sources/{id}")).await {
                Ok(d) => d,
                Err(ApiErr::NotFound) => {
                    self.missing += 1;
                    return Ok(None);
                }
                Err(e) => return Err(fatal(e)),
            };
            let title = Some(plain(&ds["title"])).filter(|t| !t.is_empty()).unwrap_or(fallback_title);
            self.tick(&title);
            // columns: the title property first, then the rest in Notion's order
            let mut cols: Vec<(String, String)> = vec![];
            if let Some(props) = ds["properties"].as_object() {
                for (name, p) in props {
                    let kind = p["type"].as_str().unwrap_or("").to_string();
                    if kind == "title" {
                        cols.insert(0, (name.clone(), kind));
                    } else if !matches!(kind.as_str(), "relation" | "rollup" | "button" | "verification" | "place") {
                        cols.push((name.clone(), kind));
                    }
                }
            }
            if cols.first().map(|c| c.1 != "title").unwrap_or(true) {
                cols.insert(0, ("Name".into(), "title".into()));
            }
            let (rows, capped) = self.c.all(Method::POST, &format!("/data_sources/{id}/query"), json!({}), MAX_ROWS).await.map_err(fatal)?;
            if capped {
                self.tree.warnings.push(format!("\"{title}\" has more than {MAX_ROWS} rows; only the first {MAX_ROWS} were imported."));
            }
            let mut table = Table {
                columns: cols.iter().map(|c| c.0.clone()).collect(),
                kinds: cols.iter().map(|c| codex_kind(&c.1).to_string()).collect(),
                rows: vec![],
            };
            let mut children = vec![];
            for row in &rows {
                let props = &row["properties"];
                let row_title = page_title(row);
                let values: Vec<String> = cols
                    .iter()
                    .map(|(name, kind)| if kind == "title" { row_title.clone() } else { prop_text(&props[name]) })
                    .collect();
                table.rows.push(values);
                let rid = norm(row["id"].as_str().unwrap_or(""));
                if self.row_bodies >= MAX_ROW_BODIES {
                    self.row_body_cap_hit = true;
                    self.tree.aliases.insert(rid, id.clone());
                    continue;
                }
                self.row_bodies += 1;
                self.visited.insert(rid.clone());
                self.tick(&row_title);
                let (blocks, kids) = self.children(rid.clone()).await?;
                if blocks.is_empty() && kids.is_empty() {
                    self.tree.aliases.insert(rid, id.clone());
                } else {
                    self.pages += 1;
                    children.push(Node { key: rid, title: row_title, icon: emoji(row), content: Content::Page(blocks), children: kids });
                }
            }
            Ok(Some(Node { key: id, title, icon: emoji(&ds), content: Content::Database(table), children }))
        })
    }

    /// The blocks under a page or block, converted, plus subpages and databases found among them.
    fn children(&mut self, id: String) -> BoxFuture<'_, Result<Blocks, String>> {
        Box::pin(async move {
            let list = match self.c.all(Method::GET, &format!("/blocks/{id}/children"), Value::Null, 20_000).await {
                Ok((l, _)) => l,
                Err(ApiErr::NotFound) => return Ok((vec![], vec![])),
                Err(e) => return Err(fatal(e)),
            };
            let mut out = vec![];
            let mut kids = vec![];
            for b in list {
                self.block(&b, &mut out, &mut kids).await?;
            }
            Ok((out, kids))
        })
    }

    async fn block(&mut self, b: &Value, out: &mut Vec<ImportBlock>, kids: &mut Vec<Node>) -> Result<(), String> {
        let ty = b["type"].as_str().unwrap_or("");
        let d = &b[ty];
        let id = norm(b["id"].as_str().unwrap_or(""));
        let has_children = b["has_children"].as_bool().unwrap_or(false);
        let text = || rich(&d["rich_text"]);
        let mut flatten_children = has_children;
        match ty {
            "paragraph" => {
                let t = text();
                if !t.trim().is_empty() {
                    out.push(ImportBlock::new("p", t));
                }
            }
            "heading_1" => out.push(ImportBlock::new("h1", text())),
            "heading_2" => out.push(ImportBlock::new("h2", text())),
            "heading_3" | "heading_4" => out.push(ImportBlock::new("h3", text())),
            "bulleted_list_item" | "toggle" => out.push(ImportBlock::new("bullet", text())),
            "numbered_list_item" => out.push(ImportBlock::new("numbered", text())),
            "to_do" => out.push(ImportBlock::new("todo", text()).with_props(json!({ "checked": d["checked"].as_bool().unwrap_or(false) }))),
            "quote" => out.push(ImportBlock::new("quote", text())),
            "callout" => {
                let em = d["icon"]["emoji"].as_str().unwrap_or("💡").to_string();
                out.push(ImportBlock::new("callout", text()).with_props(json!({ "tone": tone(d["color"].as_str().unwrap_or("")), "emoji": em })));
            }
            "code" => {
                let code = plain(&d["rich_text"]);
                out.push(ImportBlock::new("code", escape_html(&code)).with_props(json!({ "lang": d["language"].as_str().unwrap_or("") })));
            }
            "equation" => out.push(ImportBlock::new("code", escape_html(d["expression"].as_str().unwrap_or(""))).with_props(json!({ "lang": "latex" }))),
            "divider" => out.push(ImportBlock::new("divider", "")),
            "image" | "file" | "pdf" | "video" | "audio" => {
                if let Some(blk) = self.media(ty, &id, d).await {
                    out.push(blk);
                }
            }
            "bookmark" | "embed" | "link_preview" => {
                if let Some(u) = d["url"].as_str().filter(|u| u.starts_with("http")) {
                    out.push(ImportBlock::new("embed", "").with_props(json!({ "url": u })));
                }
            }
            "table" => {
                flatten_children = false;
                let header = d["has_column_header"].as_bool().unwrap_or(false);
                let rows_raw = match self.c.all(Method::GET, &format!("/blocks/{id}/children"), Value::Null, 5000).await {
                    Ok((r, _)) => r,
                    Err(ApiErr::NotFound) => vec![],
                    Err(e) => return Err(fatal(e)),
                };
                let rows: Vec<Vec<String>> = rows_raw
                    .iter()
                    .filter(|r| r["type"] == "table_row")
                    .map(|r| r["table_row"]["cells"].as_array().map(|cells| cells.iter().map(plain).collect()).unwrap_or_default())
                    .collect();
                let flat = rows.iter().map(|r| r.join(" · ")).collect::<Vec<_>>().join("\n");
                out.push(ImportBlock { kind: "table".into(), text: String::new(), props: json!({ "rows": rows, "header": header, "plain": flat }), file: None });
            }
            "child_page" => {
                flatten_children = false;
                if let Some(n) = self.page(id.clone()).await? {
                    out.push(ImportBlock::new("p", format!("<a href=\"{LINK_PREFIX}{id}\">📄 {}</a>", escape_html(&n.title))));
                    kids.push(n);
                }
            }
            "child_database" => {
                flatten_children = false;
                for n in self.database(id.clone()).await? {
                    out.push(ImportBlock::new("p", format!("<a href=\"{LINK_PREFIX}{}\">🗃️ {}</a>", n.key, escape_html(&n.title))));
                    kids.push(n);
                }
            }
            "link_to_page" => {
                let target = d["page_id"].as_str().or_else(|| d["database_id"].as_str()).or_else(|| d["data_source_id"].as_str()).map(norm);
                if let Some(t) = target {
                    out.push(ImportBlock::new("p", "").with_props(json!({ "link_to_page": t })));
                }
            }
            // containers: their content is flattened into the page
            "column_list" | "column" | "synced_block" | "meeting_notes" | "transcription" | "tab" => {}
            "table_of_contents" | "breadcrumb" | "template" => {}
            _ => {
                if d["rich_text"].is_array() {
                    out.push(ImportBlock::new("p", text()));
                } else {
                    self.unsupported += 1;
                }
            }
        }
        if flatten_children {
            let (more, more_kids) = self.children(id).await?;
            out.extend(more);
            kids.extend(more_kids);
        }
        Ok(())
    }

    async fn media(&mut self, ty: &str, id: &str, d: &Value) -> Option<ImportBlock> {
        let caption = plain(&d["caption"]);
        let hosted = d["type"].as_str() == Some("file") || d["type"].as_str() == Some("file_upload");
        let url = d["file"]["url"].as_str().or_else(|| d["external"]["url"].as_str()).unwrap_or("").to_string();
        if url.is_empty() {
            return None;
        }
        if !hosted {
            // external URLs stay links: Codex shows the image or embed from its source
            return Some(match ty {
                "image" => ImportBlock::new("image", "").with_props(json!({ "url": url, "caption": caption })),
                _ => ImportBlock::new("embed", "").with_props(json!({ "url": url })),
            });
        }
        let ok_scheme = url.starts_with("https://") || (self.allow_http && url.starts_with("http://"));
        let name = d["name"].as_str().map(String::from).filter(|n| !n.is_empty()).unwrap_or_else(|| file_name_from_url(&url));
        let key = format!("file:{id}");
        let bytes = if ok_scheme { self.download(&url).await } else { None };
        let Some(bytes) = bytes else {
            self.tree.warnings.push(format!("Couldn't download \"{name}\" from Notion; it was skipped."));
            return None;
        };
        let mime = mime_guess::from_path(&name).first_or_octet_stream().to_string();
        let kind = match ty {
            "image" => "image",
            "video" if mime.starts_with("video/") => "video",
            _ => "file",
        };
        self.tree.files.insert(key.clone(), ImportFile { name: name.clone(), mime, bytes });
        let props = match kind {
            "image" => json!({ "caption": caption }),
            "video" => json!({ "name": name }),
            _ => json!({}),
        };
        Some(ImportBlock { kind: kind.into(), text: String::new(), props, file: Some(key) })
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
            if buf.len() > MAX_FILE || self.files_total + buf.len() > MAX_FILES_TOTAL {
                return None;
            }
        }
        self.files_total += buf.len();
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

    async fn mock(base: String, req: Request) -> axum::response::Response {
        if req.headers().get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer good-token") && !req.uri().path().starts_with("/files/") {
            return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "message": "API token is invalid." }))).into_response();
        }
        assert!(req.uri().path().starts_with("/files/") || req.headers().get("notion-version").is_some());
        let path = req.uri().path().trim_start_matches("/v1").to_string();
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
        let v = match path.as_str() {
            "/search" => list(vec![
                page_obj(HOME, "Home", json!({ "type": "workspace", "workspace": true })),
                page_obj(CHILD, "Child", json!({ "type": "page_id", "page_id": HOME })),
                row(ROW1, "Row one", "Done", true, 3.0),
                json!({ "object": "data_source", "id": DS, "title": txt("Tasks"), "parent": { "type": "database_id", "database_id": DB },
                        "database_parent": { "type": "page_id", "page_id": HOME } }),
            ]),
            p if p == format!("/pages/{HOME}") => page_obj(HOME, "Home", json!({ "type": "workspace" })),
            p if p == format!("/pages/{CHILD}") => page_obj(CHILD, "Child", json!({ "type": "page_id", "page_id": HOME })),
            p if p == format!("/pages/{SECRET}") => return (StatusCode::NOT_FOUND, axum::Json(json!({ "message": "not shared" }))).into_response(),
            p if p == format!("/blocks/{HOME}/children") => list(vec![
                blk("01", "paragraph", json!({ "rich_text": [
                    { "type": "text", "plain_text": "Hello ", "text": { "content": "Hello " }, "annotations": { "bold": true } },
                    { "type": "mention", "plain_text": "Child", "mention": { "type": "page", "page": { "id": CHILD } }, "annotations": {} },
                    { "type": "text", "plain_text": " and ", "text": { "content": " and " }, "annotations": {} },
                    { "type": "text", "plain_text": "secret", "text": { "content": "secret", "link": { "url": format!("/{SECRET}") } }, "annotations": {} },
                    { "type": "text", "plain_text": " site", "text": { "content": " site", "link": { "url": "https://example.com" } }, "annotations": { "italic": true } }
                ] }), false),
                blk("02", "heading_2", json!({ "rich_text": txt("Section") }), false),
                blk("03", "to_do", json!({ "rich_text": txt("Task"), "checked": true }), false),
                blk("04", "callout", json!({ "rich_text": txt("Careful"), "icon": { "type": "emoji", "emoji": "⚠️" }, "color": "red_background" }), false),
                blk("05", "code", json!({ "rich_text": txt("let x = 1 < 2;"), "language": "rust" }), false),
                blk(IMG, "image", json!({ "type": "file", "file": { "url": format!("{base}/files/pic.png?X-Amz=1") }, "caption": txt("A picture") }), false),
                blk(TABLE, "table", json!({ "table_width": 2, "has_column_header": true }), true),
                blk(TOGGLE, "toggle", json!({ "rich_text": txt("More") }), true),
                blk(CHILD, "child_page", json!({ "title": "Child" }), true),
                blk(DB, "child_database", json!({ "title": "Tasks" }), false),
                blk("06", "link_to_page", json!({ "type": "page_id", "page_id": CHILD }), false),
                blk("07", "table_of_contents", json!({}), false),
                blk("08", "some_future_block", json!({}), false),
                blk("09", "paragraph", json!({ "rich_text": [] }), false),
            ]),
            p if p == format!("/blocks/{TABLE}/children") => list(vec![
                blk("t1", "table_row", json!({ "cells": [txt("Tool"), txt("Owner")] }), false),
                blk("t2", "table_row", json!({ "cells": [txt("Slack"), txt("Ops")] }), false),
            ]),
            p if p == format!("/blocks/{TOGGLE}/children") => list(vec![blk("10", "paragraph", json!({ "rich_text": txt("Hidden text") }), false)]),
            p if p == format!("/blocks/{CHILD}/children") => list(vec![blk("11", "paragraph", json!({ "rich_text": txt("Child body") }), false)]),
            p if p == format!("/databases/{DB}") => json!({ "object": "database", "id": DB, "title": txt("Tasks"), "data_sources": [{ "id": DS, "name": "Tasks" }] }),
            p if p == format!("/data_sources/{DS}") => json!({ "object": "data_source", "id": DS, "title": txt("Tasks"), "properties": {
                "Done": { "type": "checkbox" }, "Due": { "type": "date" }, "Name": { "type": "title" },
                "Points": { "type": "number" }, "Related": { "type": "relation" }, "Status": { "type": "status" } } }),
            p if p == format!("/data_sources/{DS}/query") => list(vec![row(ROW1, "Row one", "Done", true, 3.0), row(ROW2, "Row two", "To do", false, 1.5)]),
            p if p == format!("/blocks/{ROW1}/children") => list(vec![]),
            p if p == format!("/blocks/{ROW2}/children") => list(vec![blk("12", "paragraph", json!({ "rich_text": txt("Row notes") }), false)]),
            "/files/pic.png" => return ([("content-type", "image/png")], b"\x89PNG-bytes".to_vec()).into_response(),
            _ => return (StatusCode::NOT_FOUND, axum::Json(json!({ "message": format!("no mock for {path}") }))).into_response(),
        };
        axum::Json(v).into_response()
    }

    async fn serve() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let b2 = base.clone();
        let app = Router::new().fallback(move |req: Request| mock(b2.clone(), req));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn lists_and_fetches() {
        let base = serve().await;
        let http = reqwest::Client::new();
        let api = format!("{base}/v1");

        let err = list_with(&http, &api, "bad-token").await.unwrap_err();
        assert!(err.contains("didn't accept this token"));

        let items = list_with(&http, &api, "good-token").await.unwrap();
        let summary: Vec<(String, String, Option<String>)> = items.iter().map(|i| (i.title.clone(), i.kind.clone(), i.parent_id.clone())).collect();
        assert_eq!(summary, vec![
            ("Home".into(), "page".into(), None),
            ("Child".into(), "page".into(), Some(HOME.into())),
            ("Tasks".into(), "database".into(), Some(HOME.into())),
        ]);

        let home = items[0].clone();
        let missing = RemoteItem { id: SECRET.into(), title: "Secret".into(), kind: "page".into(), ..Default::default() };
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        let progress: Progress = Arc::new(move |_, t| seen2.lock().unwrap().push(t.to_string()));
        let tree = fetch_with(&http, &api, "good-token", &[home, missing], Some(progress)).await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["Home", "Child", "Tasks", "Row one", "Row two"]);
        assert_eq!(tree.roots.len(), 1);
        let root = &tree.roots[0];
        assert_eq!((root.title.as_str(), root.icon.as_str()), ("Home", "🏠"));
        let Content::Page(blocks) = &root.content else { panic!() };
        let kinds: Vec<&str> = blocks.iter().map(|b| b.kind.as_str()).collect();
        assert_eq!(kinds, ["p", "h2", "todo", "callout", "code", "image", "table", "bullet", "p", "p", "p", "p"]);
        let first = &blocks[0].text;
        assert!(first.contains("<b>Hello </b>"), "{first}");
        assert!(first.contains(&format!("<a href=\"codex-import:{CHILD}\">Child</a>")), "{first}");
        // a page that wasn't imported links back to Notion
        assert!(first.contains(&format!("<a href=\"https://www.notion.so/{SECRET}\">secret</a>")), "{first}");
        assert!(first.contains("<a href=\"https://example.com\"><i> site</i></a>"), "{first}");
        assert_eq!(blocks[2].props["checked"], true);
        assert_eq!(blocks[3].props["tone"], "danger");
        assert_eq!(blocks[4].text, "let x = 1 &lt; 2;");
        assert_eq!(blocks[5].props["caption"], "A picture");
        assert_eq!(blocks[6].props["rows"], json!([["Tool", "Owner"], ["Slack", "Ops"]]));
        assert_eq!(blocks[8].text, "Hidden text");
        assert!(blocks[9].text.contains("📄 Child"));
        assert!(blocks[10].text.contains(&format!("codex-import:{DS}")));
        assert_eq!(blocks[11].text, format!("<a href=\"codex-import:{CHILD}\">↗ Child</a>"));

        let file = tree.files.get(&format!("file:{IMG}")).unwrap();
        assert_eq!((file.name.as_str(), file.mime.as_str(), file.bytes.as_slice()), ("pic.png", "image/png", &b"\x89PNG-bytes"[..]));

        let titles: Vec<&str> = root.children.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Child", "Tasks"]);
        let db = &root.children[1];
        let Content::Database(t) = &db.content else { panic!() };
        assert_eq!(t.columns, ["Name", "Done", "Due", "Points", "Status"]);
        assert_eq!(t.kinds, ["title", "checkbox", "date", "number", "select"]);
        assert_eq!(t.rows[0], ["Row one", "Yes", "2026-01-05", "3", "Done"]);
        assert_eq!(t.rows[1][3], "1.5");
        // a row with content becomes a page under the database; an empty one is folded in
        assert_eq!(db.children.len(), 1);
        assert_eq!(db.children[0].title, "Row two");
        assert_eq!(tree.aliases.get(ROW1).map(String::as_str), Some(DS));
        assert_eq!(tree.aliases.get(DB).map(String::as_str), Some(DS));

        assert!(tree.warnings.iter().any(|w| w.contains("weren't shared")), "{:?}", tree.warnings);
        assert!(tree.warnings.iter().any(|w| w.contains("doesn't support")), "{:?}", tree.warnings);
    }

    #[test]
    fn link_ids() {
        assert_eq!(notion_link_id("https://www.notion.so/My-Page-0123456789abcdef0123456789abcdef?pvs=4").as_deref(), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(notion_link_id("/0123456789abcdef0123456789abcdef").as_deref(), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(notion_link_id("https://example.com/0123456789abcdef0123456789abcdef"), None);
        assert_eq!(norm("01234567-89ab-cdef-0123-456789ABCDEF"), "0123456789abcdef0123456789abcdef");
    }
}
