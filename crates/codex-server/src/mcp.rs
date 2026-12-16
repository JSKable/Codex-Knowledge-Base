//! Model Context Protocol server at `/mcp` (Streamable HTTP, JSON responses, no sessions),
//! so Claude and other AI assistants can search, read and write Codex as the person who
//! connected them. Every tool goes through the same handlers and permission checks as the
//! app; nothing is visible to the assistant that the person couldn't see themselves.

use crate::{api_ai, api_comments as cm, api_db, api_pages as pg, api_spaces, common::*, import, oauth, search, S};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use codex_core::{markdown, text::strip_html, *};
use serde_json::{json, Map, Value};

/// Newest first; we answer with the client's version when we know it.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// Keep tool results a reasonable size for a model's context.
const MAX_TEXT: usize = 60_000;

fn unauthorized(st: &S, headers: &HeaderMap, expired: bool) -> Response {
    let meta = format!("{}/.well-known/oauth-protected-resource", oauth::base_url(st, headers));
    let mut v = format!("Bearer resource_metadata=\"{meta}\", scope=\"codex:read codex:write offline_access\"");
    if expired {
        v.push_str(", error=\"invalid_token\", error_description=\"The access token is invalid or expired\"");
    }
    (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, v)], Json(json!({ "error": "Sign in required" }))).into_response()
}

/// Browsers may only call /mcp from Codex itself or Claude; server-to-server calls send no
/// Origin at all.
fn origin_ok(st: &S, headers: &HeaderMap) -> bool {
    let Some(o) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    let base = oauth::base_url(st, headers);
    o == base || o == "https://claude.ai" || o == "https://claude.com" || o.starts_with("http://localhost") || o.starts_with("http://127.0.0.1")
}

/// GET would open a server-to-client event stream; we don't send unprompted messages.
pub async fn get_not_allowed() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

pub async fn handle(State(st): State<S>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if !origin_ok(&st, &headers) {
        return (StatusCode::FORBIDDEN, "Origin not allowed").into_response();
    }
    if let Some(v) = headers.get("mcp-protocol-version").and_then(|v| v.to_str().ok()) {
        if !VERSIONS.contains(&v) {
            return (StatusCode::BAD_REQUEST, format!("Unsupported MCP-Protocol-Version {v}")).into_response();
        }
    }
    if !st.settings().connectors_enabled {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "AI connectors are turned off for this workspace" }))).into_response();
    }
    let (user, write) = match oauth::mcp_auth(&st, &headers) {
        oauth::McpAuth::Ok { user, write } => (user, write),
        oauth::McpAuth::Expired => return unauthorized(&st, &headers, true),
        oauth::McpAuth::Missing => return unauthorized(&st, &headers, false),
    };
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return Json(rpc_error(Value::Null, -32700, "Parse error")).into_response(),
    };
    let ip = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next()).unwrap_or("").trim().to_string();
    let ctx = Ctx { st: st.clone(), auth: Auth { user, token: String::new(), ip }, write, base: oauth::base_url(&st, &headers) };
    // batches (older protocol versions) are answered as an array
    if let Value::Array(items) = msg {
        let mut out = vec![];
        for m in items {
            if let Some(r) = dispatch(&ctx, m).await {
                out.push(r);
            }
        }
        return if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() };
    }
    match dispatch(&ctx, msg).await {
        Some(r) => Json(r).into_response(),
        // notifications and responses get 202 with no body
        None => StatusCode::ACCEPTED.into_response(),
    }
}

struct Ctx {
    st: S,
    auth: Auth,
    write: bool,
    base: String,
}

impl Ctx {
    fn a(&self) -> Auth {
        Auth { user: self.auth.user.clone(), token: String::new(), ip: self.auth.ip.clone() }
    }
    fn link(&self, id: &str) -> String {
        format!("{}/#/page/{id}", self.base)
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

async fn dispatch(ctx: &Ctx, m: Value) -> Option<Value> {
    let id = m.get("id").cloned();
    let method = m["method"].as_str().unwrap_or("").to_string();
    // a notification (no id) or a response to us: nothing to answer
    let id = match id {
        Some(id) if !method.is_empty() => id,
        _ => return None,
    };
    let params = m.get("params").cloned().unwrap_or(json!({}));
    let result = match method.as_str() {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = if VERSIONS.contains(&asked) { asked } else { VERSIONS[0] };
            let org = ctx.st.settings().org_name;
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "codex", "title": format!("{org} (Codex)"), "version": env!("CARGO_PKG_VERSION") },
                "instructions": format!(
                    "Codex is {org}'s knowledge base: spaces contain pages (documents), live docs, whiteboards and databases. \
                     Use `search` first to find pages, then `get_page` to read one. Link to pages with the url each tool returns. \
                     You act as {}: you see only what they can see{}.",
                    ctx.auth.user.name,
                    if ctx.write { ", and changes you make are recorded as theirs" } else { ", read-only" }
                ),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(ctx) })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if !tools(ctx).iter().any(|t| t["name"] == name) {
                Err((-32602, format!("Unknown tool: {name}")))
            } else {
                Ok(match call(ctx, name, &args).await {
                    Ok(text) => json!({ "content": [{ "type": "text", "text": clip(text) }], "isError": false }),
                    // tool failures are results the model can read and react to
                    Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
                })
            }
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        _ => Err((-32601, format!("Method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, msg)) => rpc_error(id, code, &msg),
    })
}

fn clip(mut s: String) -> String {
    if s.len() > MAX_TEXT {
        let mut cut = MAX_TEXT;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n\n[… cut short: the rest is too long to return at once]");
    }
    s
}

fn tool(name: &str, title: &str, description: &str, props: Value, required: &[&str], read_only: bool) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": { "type": "object", "properties": props, "required": required, "additionalProperties": false },
        "annotations": { "title": title, "readOnlyHint": read_only, "destructiveHint": false, "idempotentHint": read_only, "openWorldHint": false },
    })
}

fn tools(ctx: &Ctx) -> Vec<Value> {
    let mut t = vec![
        tool(
            "search",
            "Search Codex",
            "Search pages, live docs, whiteboards, databases, comments and attachments the user can see. Combines keyword and meaning-based matching. Returns page ids, titles, where they live and a snippet.",
            json!({
                "query": { "type": "string", "description": "What to look for, in words" },
                "space_id": { "type": "string", "description": "Only this space (ids from list_spaces)" },
                "kind": { "type": "string", "enum": ["page", "live", "whiteboard", "database"], "description": "Only this type" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 25, "description": "At most this many results (default 10)" }
            }),
            &["query"],
            true,
        ),
        tool(
            "get_page",
            "Read a page",
            "Read a page as Markdown with its title, space, author and last edit. Databases come back as a table of their rows; whiteboards as the text on them.",
            json!({ "page_id": { "type": "string", "description": "The page id (from search or list_pages)" } }),
            &["page_id"],
            true,
        ),
        tool("list_spaces", "List spaces", "The spaces the user can see, with their ids, descriptions and the user's role in each.", json!({}), &[], true),
        tool(
            "list_pages",
            "List pages in a space",
            "The pages in a space as an indented outline, with ids, types and when each was last edited.",
            json!({ "space_id": { "type": "string" } }),
            &["space_id"],
            true,
        ),
        tool(
            "get_comments",
            "Read comments",
            "The comment threads on a page, with who wrote them, what they quote and whether they're resolved.",
            json!({ "page_id": { "type": "string" } }),
            &["page_id"],
            true,
        ),
    ];
    if ctx.st.settings().ai_enabled {
        t.push(tool(
            "ask",
            "Ask Codex",
            "Ask a question and get an answer written from the knowledge base with numbered sources. Useful for broad questions; for exact wording, search and read the pages.",
            json!({ "question": { "type": "string" } }),
            &["question"],
            true,
        ));
    }
    if ctx.write {
        t.extend([
            tool(
                "create_page",
                "Create a page",
                "Create a new page (a structured document, saved as a draft) in a space, optionally under another page, with Markdown content: # headings, - bullets, 1. numbered, - [ ] to-dos, > quotes, ``` code, --- dividers, **bold**.",
                json!({
                    "space_id": { "type": "string" },
                    "title": { "type": "string" },
                    "content": { "type": "string", "description": "Markdown" },
                    "parent_id": { "type": "string", "description": "Put it under this page" }
                }),
                &["space_id", "title"],
                false,
            ),
            tool(
                "append_to_page",
                "Add to a page",
                "Add Markdown content to the end of an existing page or live doc. Nothing already there is changed.",
                json!({ "page_id": { "type": "string" }, "content": { "type": "string", "description": "Markdown" } }),
                &["page_id", "content"],
                false,
            ),
            tool(
                "add_comment",
                "Comment on a page",
                "Add a comment to a page, or reply to a comment. People watching the page are notified; @mentions notify that person.",
                json!({
                    "page_id": { "type": "string" },
                    "text": { "type": "string" },
                    "reply_to": { "type": "string", "description": "Comment id to reply to" }
                }),
                &["page_id", "text"],
                false,
            ),
            tool(
                "add_database_row",
                "Add a database row",
                "Add a row to a database. Give values by column name, as text (e.g. {\"Task\": \"Write launch post\", \"Status\": \"In progress\", \"Due\": \"2026-12-20\"}). Read the database with get_page first to see its columns and options.",
                json!({
                    "database_id": { "type": "string" },
                    "values": { "type": "object", "additionalProperties": { "type": ["string", "number", "boolean"] } }
                }),
                &["database_id", "values"],
                false,
            ),
        ]);
    }
    t
}

fn s<'a>(args: &'a Value, k: &str) -> &'a str {
    args[k].as_str().map(str::trim).unwrap_or("")
}

fn need<'a>(args: &'a Value, k: &str) -> Result<&'a str, String> {
    Some(s(args, k)).filter(|v| !v.is_empty()).ok_or_else(|| format!("Missing `{k}`"))
}

fn err(e: AppError) -> String {
    e.1
}

async fn call(ctx: &Ctx, name: &str, args: &Value) -> Result<String, String> {
    let st = ctx.st.clone();
    match name {
        "search" => {
            let q = need(args, "query")?;
            let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 25) as usize;
            let hits = {
                let conn = st.db();
                search::run_search(&conn, &ctx.auth.user, q, Some(s(args, "space_id")).filter(|x| !x.is_empty()), None, Some(s(args, "kind")).filter(|x| !x.is_empty()), limit)
            };
            if hits.is_empty() {
                return Ok(format!("Nothing found for “{q}”. Try other words, or list_spaces / list_pages to browse."));
            }
            Ok(hits
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    format!(
                        "{}. {} [{}] — {}{}\n   id: {} · {}\n   {}",
                        i + 1,
                        h.title,
                        h.kind,
                        h.space_name,
                        if h.source != "page" { format!(" (matched in a {})", h.source) } else { String::new() },
                        h.page_id,
                        ctx.link(&h.page_id),
                        h.snippet
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "get_page" => {
            let id = need(args, "page_id")?.to_string();
            let p = pg::get_page(State(st.clone()), ctx.a(), Path(id.clone())).await.map_err(err)?.0;
            let head = format!(
                "Space: {} · Type: {} · By {} · edited {} by {}{}\nURL: {}\n\n",
                p.space.name,
                p.meta.kind,
                p.author_name,
                date(p.meta.updated_at),
                p.editor_name,
                if p.meta.kind == "page" { if p.meta.version > 0 { format!(" · published v{}", p.meta.version) } else { " · draft".into() } } else { String::new() },
                ctx.link(&id)
            );
            let body = match p.meta.kind.as_str() {
                "database" => {
                    let d = api_db::get_db(State(st.clone()), ctx.a(), Path(id.clone())).await.map_err(err)?.0;
                    format!("# {}\n\n{}", p.meta.title, db_table(&d))
                }
                "whiteboard" => {
                    let (_, _, text) = {
                        let conn = st.db();
                        search::page_text(&conn, &id)
                    };
                    format!("# {}\n\nText on this whiteboard:\n\n{}", p.meta.title, text)
                }
                _ => {
                    // readers see the published version of a structured page; editors the latest
                    let blocks = if p.meta.kind == "page" && !p.can_edit { p.published.clone().unwrap_or(p.blocks.clone()) } else { p.blocks.clone() };
                    markdown::blocks_to_markdown(&p.meta.title, &blocks)
                }
            };
            let children = if p.children.is_empty() {
                String::new()
            } else {
                format!("\n\nChild pages:\n{}", p.children.iter().map(|c| format!("- {} [{}] id: {}", c.title, c.kind, c.id)).collect::<Vec<_>>().join("\n"))
            };
            Ok(format!("{head}{body}{children}"))
        }
        "list_spaces" => {
            let spaces = {
                let conn = st.db();
                api_spaces::list_spaces(&conn, &ctx.auth.user)
            };
            if spaces.is_empty() {
                return Ok("You don't have access to any spaces yet.".into());
            }
            Ok(spaces.iter().map(|s| format!("- {} {} — id: {} · your role: {} · {} pages\n  {}", s.icon, s.name, s.id, s.my_role, s.page_count, s.description)).collect::<Vec<_>>().join("\n"))
        }
        "list_pages" => {
            let space = need(args, "space_id")?;
            let pages = {
                let conn = st.db();
                api_spaces::load_space(&conn, &ctx.auth.user, space).map_err(err)?;
                query_pages(&conn, &ctx.auth.user, "space_id=?1 AND archived=0 ORDER BY pos, created_at", &[&space])
            };
            if pages.is_empty() {
                return Ok("This space has no pages yet.".into());
            }
            let mut out = String::new();
            fn walk(out: &mut String, pages: &[PageMeta], parent: Option<&str>, depth: usize) {
                for p in pages.iter().filter(|p| p.parent_id.as_deref() == parent) {
                    out.push_str(&format!("{}- {} [{}] id: {} · edited {}\n", "  ".repeat(depth), p.title, p.kind, p.id, date(p.updated_at)));
                    if depth < 12 {
                        walk(out, pages, Some(&p.id), depth + 1);
                    }
                }
            }
            // pages whose parent the user can't see go at the top level
            let ids: Vec<&str> = pages.iter().map(|p| p.id.as_str()).collect();
            let roots: Vec<PageMeta> = pages.iter().map(|p| {
                let mut p = p.clone();
                if p.parent_id.as_deref().is_some_and(|x| !ids.contains(&x)) {
                    p.parent_id = None;
                }
                p
            }).collect();
            walk(&mut out, &roots, None, 0);
            Ok(out)
        }
        "get_comments" => {
            let id = need(args, "page_id")?.to_string();
            let list = cm::list(State(st), ctx.a(), Path(id)).await.map_err(err)?.0;
            if list.is_empty() {
                return Ok("No comments on this page.".into());
            }
            Ok(list
                .iter()
                .map(|c| {
                    format!(
                        "{}[{}] {} ({}){}{}: {}",
                        if c.parent_id.is_some() { "    ↳ " } else { "- " },
                        c.id,
                        c.author_name,
                        date(c.created_at),
                        if c.resolved { " · resolved" } else { "" },
                        if c.quote.is_empty() { String::new() } else { format!(" on “{}”", c.quote) },
                        strip_html(&c.body)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "ask" => {
            let q = need(args, "question")?;
            let r = api_ai::run(State(st), ctx.a(), Json(AiReq { op: "ask".into(), prompt: q.into(), ..Default::default() })).await.map_err(err)?.0;
            let sources = r.sources.iter().enumerate().map(|(i, s)| format!("[{}] {} — id: {} · {}", i + 1, s.title, s.page_id, ctx.link(&s.page_id))).collect::<Vec<_>>().join("\n");
            Ok(format!("{}\n\nSources:\n{sources}\n\n(Answered by {})", r.text, r.provider))
        }
        "create_page" => {
            let space = need(args, "space_id")?.to_string();
            let title = need(args, "title")?.chars().take(200).collect::<String>();
            let parent = Some(s(args, "parent_id").to_string()).filter(|x| !x.is_empty());
            let np = NewPage { space_id: space, parent_id: parent, title, kind: "page".into(), template: None };
            let meta = pg::create(State(st.clone()), ctx.a(), Json(np)).await.map_err(err)?.0;
            let content = s(args, "content");
            if !content.is_empty() {
                write_blocks(ctx, &meta.id, content, true).await?;
            }
            Ok(format!("Created “{}” as a draft. id: {} · {}", meta.title, meta.id, ctx.link(&meta.id)))
        }
        "append_to_page" => {
            let id = need(args, "page_id")?.to_string();
            let content = need(args, "content")?;
            let kind = {
                let conn = st.db();
                require_edit(&conn, &ctx.auth.user, &id).map_err(err)?;
                load_page(&conn, &id).map_err(err)?.kind
            };
            if kind != "page" && kind != "live" {
                return Err(format!("That's a {kind}, not a document: only pages and live docs can be added to."));
            }
            let n = write_blocks(ctx, &id, content, false).await?;
            Ok(format!("Added {n} block{} to the end of the page. {}", if n == 1 { "" } else { "s" }, ctx.link(&id)))
        }
        "add_comment" => {
            let id = need(args, "page_id")?.to_string();
            let text = need(args, "text")?;
            let body = codex_core::text::escape_html(text).replace('\n', "<br>");
            let n: NewComment = serde_json::from_value(json!({ "parent_id": Some(s(args, "reply_to")).filter(|x| !x.is_empty()), "block_id": null, "body": body })).map_err(|e| e.to_string())?;
            let c = cm::create(State(st), ctx.a(), Path(id.clone()), Json(n)).await.map_err(err)?.0;
            Ok(format!("Comment added (id: {}). {}", c.id, ctx.link(&id)))
        }
        "add_database_row" => {
            let id = need(args, "database_id")?.to_string();
            let given = args["values"].as_object().cloned().unwrap_or_default();
            let props = {
                let conn = st.db();
                require_edit(&conn, &ctx.auth.user, &id).map_err(err)?;
                api_db::load_props(&conn, &id)
            };
            if props.is_empty() {
                return Err("That isn't a database (or it has no columns).".into());
            }
            let mut values = Map::new();
            let mut unknown = vec![];
            for (k, v) in given {
                let raw = match &v {
                    Value::String(x) => x.clone(),
                    other => other.to_string(),
                };
                match props.iter().find(|p| p.name.eq_ignore_ascii_case(k.trim()) || p.id == k) {
                    Some(p) if p.kind == "ai_summary" || p.kind == "relation" || p.kind == "person" => unknown.push(format!("{} (can't be set here)", p.name)),
                    Some(p) => {
                        values.insert(p.id.clone(), import::cell_value(&p.kind, &raw));
                    }
                    None => unknown.push(k),
                }
            }
            if values.is_empty() {
                return Err(format!("None of those columns exist. Columns: {}", props.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")));
            }
            let req: api_db::RowReq = serde_json::from_value(json!({ "values": values })).map_err(|e| e.to_string())?;
            let row = api_db::add_row(State(st), ctx.a(), Path(id.clone()), Json(req)).await.map_err(err)?.0;
            let mut msg = format!("Row added (id: {}). {}", row.id, ctx.link(&id));
            if !unknown.is_empty() {
                msg.push_str(&format!("\nNot set: {}.", unknown.join(", ")));
            }
            Ok(msg)
        }
        _ => Err(format!("Unknown tool {name}")),
    }
}

/// Markdown into blocks at the end of a page (or as its whole content when it's new).
async fn write_blocks(ctx: &Ctx, page_id: &str, content: &str, replace: bool) -> Result<usize, String> {
    let start = if replace {
        0.0
    } else {
        let conn = ctx.st.db();
        load_blocks(&conn, page_id).iter().map(|b| b.pos).fold(0.0, f64::max)
    };
    let blocks: Vec<Block> = markdown::lines_to_blocks(content)
        .into_iter()
        .enumerate()
        .map(|(i, (kind, text, props))| Block { id: crate::db::uid(), page_id: page_id.into(), pos: start + (i as f64 + 1.0) * 1024.0, kind, text, props, ts: 0, updated_by: String::new() })
        .collect();
    let n = blocks.len();
    if n == 0 {
        return Ok(0);
    }
    let ops: pg::BlockOps = serde_json::from_value(json!({ "upserts": blocks, "replace_all": replace })).map_err(|e| e.to_string())?;
    let _ = pg::upsert_blocks(State(ctx.st.clone()), ctx.a(), Path(page_id.to_string()), Json(ops)).await.map_err(err)?;
    Ok(n)
}

fn db_table(d: &DbData) -> String {
    let props: Vec<&DbProp> = d.props.iter().collect();
    if props.is_empty() {
        return "(no columns)".into();
    }
    let cell = |p: &DbProp, v: Option<&Value>| -> String {
        let Some(v) = v else { return String::new() };
        let t = match v {
            Value::Array(a) => a
                .iter()
                .map(|x| match x.as_str() {
                    Some(id) if p.kind == "relation" => d.titles.get(id).cloned().unwrap_or_else(|| id.to_string()),
                    Some(s) => s.to_string(),
                    None => x.to_string(),
                })
                .collect::<Vec<_>>()
                .join(", "),
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            Value::Bool(b) => if *b { "yes".into() } else { "no".into() },
            other => other.to_string(),
        };
        t.replace('|', "\\|").replace('\n', " ")
    };
    let mut out = format!("| {} |\n|{}|\n", props.iter().map(|p| format!("{} ({})", p.name, p.kind)).collect::<Vec<_>>().join(" | "), vec!["---"; props.len()].join("|"));
    for r in d.rows.iter().take(500) {
        out.push_str(&format!("| {} |\n", props.iter().map(|p| cell(p, r.values.get(&p.id))).collect::<Vec<_>>().join(" | ")));
    }
    if d.rows.len() > 500 {
        out.push_str(&format!("\n({} more rows not shown)\n", d.rows.len() - 500));
    }
    let selects: Vec<String> = props
        .iter()
        .filter(|p| p.kind == "select" || p.kind == "multi")
        .filter_map(|p| {
            let opts: Vec<&str> = p.options["options"].as_array()?.iter().filter_map(|o| o["name"].as_str()).collect();
            (!opts.is_empty()).then(|| format!("{}: {}", p.name, opts.join(", ")))
        })
        .collect();
    if !selects.is_empty() {
        out.push_str(&format!("\nOptions — {}\n", selects.join("; ")));
    }
    out.push_str(&format!("\n{} rows. Row ids: {}\n", d.rows.len(), d.rows.iter().take(50).map(|r| r.id.as_str()).collect::<Vec<_>>().join(", ")));
    out
}

fn date(ms: i64) -> String {
    // days since the epoch → civil date (UTC)
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates_are_civil_utc() {
        assert_eq!(super::date(0), "1970-01-01");
        assert_eq!(super::date(1_797_268_771_843), "2026-12-14");
    }
}
