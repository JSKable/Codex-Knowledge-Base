//! Shared server plumbing: errors, auth extractor, permissions, audit chain, notifications, row mappers.

use crate::{db, S};
use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{request::Parts, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use codex_core::*;
use rusqlite::{params, Connection, OptionalExtension, Row};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};

// ------------------------------------------------------------------ errors

#[derive(Debug)]
pub struct AppError(pub StatusCode, pub String);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        match e {
            rusqlite::Error::QueryReturnedNoRows => AppError(StatusCode::NOT_FOUND, "Not found".into()),
            e => AppError(StatusCode::INTERNAL_SERVER_ERROR, format!("database error: {e}")),
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError(StatusCode::BAD_REQUEST, e.to_string())
    }
}

pub type R<T> = Result<Json<T>, AppError>;

pub fn bad(msg: impl Into<String>) -> AppError {
    AppError(StatusCode::BAD_REQUEST, msg.into())
}
pub fn forbidden(msg: impl Into<String>) -> AppError {
    AppError(StatusCode::FORBIDDEN, msg.into())
}
pub fn not_found() -> AppError {
    AppError(StatusCode::NOT_FOUND, "Not found".into())
}
pub fn ok() -> R<serde_json::Value> {
    Ok(Json(serde_json::json!({ "ok": true })))
}

// ------------------------------------------------------------------ users

pub const USER_COLS: &str = "id,email,name,handle,role,color,ring,disabled,created_at";

pub fn user_row(r: &Row) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get(0)?,
        email: r.get(1)?,
        name: r.get(2)?,
        handle: r.get(3)?,
        role: r.get(4)?,
        color: r.get(5)?,
        ring: r.get(6)?,
        disabled: r.get::<_, i64>(7)? != 0,
        created_at: r.get(8)?,
    })
}

pub fn load_user(conn: &Connection, id: &str) -> rusqlite::Result<User> {
    conn.query_row(&format!("SELECT {USER_COLS} FROM users WHERE id=?1"), [id], user_row)
}

pub fn user_name(conn: &Connection, id: &str) -> String {
    conn.query_row("SELECT name FROM users WHERE id=?1", [id], |r| r.get(0)).unwrap_or_else(|_| "Someone".into())
}

/// Authenticated caller. Accepts `Authorization: Bearer <token>` or `?token=` (for media/ws).
#[derive(Clone)]
pub struct Auth {
    pub user: User,
    pub token: String,
    pub ip: String,
}

pub fn bearer(parts: &Parts) -> Option<String> {
    if let Some(h) = parts.headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(t) = h.strip_prefix("Bearer ") {
            return Some(t.trim().to_string());
        }
    }
    parts.uri.query().and_then(|q| {
        q.split('&').find_map(|kv| kv.strip_prefix("token=").map(|v| v.to_string()))
    })
}

pub fn user_for_token(conn: &Connection, token: &str) -> Option<User> {
    let uid: Option<String> = conn
        .query_row(
            "SELECT user_id FROM sessions WHERE token=?1 AND (expires_at=0 OR expires_at>?2)",
            params![token, db::now()],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    uid.and_then(|id| load_user(conn, &id).ok()).filter(|u| !u.disabled)
}

impl FromRequestParts<S> for Auth {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &S) -> Result<Self, Self::Rejection> {
        let token = bearer(parts).ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "Sign in required".into()))?;
        let user = {
            let conn = st.db();
            user_for_token(&conn, &token)
        }
        .ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "Session expired".into()))?;
        let ip = client_ip(st, &parts.headers, parts.extensions.get::<ConnectInfo<SocketAddr>>());
        Ok(Auth { user, token, ip })
    }
}

/// Optional auth (public share links, info).
pub struct MaybeAuth(pub Option<User>);

impl FromRequestParts<S> for MaybeAuth {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &S) -> Result<Self, Self::Rejection> {
        let user = bearer(parts).and_then(|t| user_for_token(&st.db(), &t));
        Ok(MaybeAuth(user))
    }
}

pub fn require_admin(a: &Auth) -> Result<(), AppError> {
    if a.user.is_admin() {
        Ok(())
    } else {
        Err(forbidden("Administrator role required"))
    }
}

pub fn client_ip(st: &S, headers: &HeaderMap, ci: Option<&ConnectInfo<SocketAddr>>) -> String {
    if st.cfg.trust_proxy {
        if let Some(f) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(first) = f.split(',').next() {
                return first.trim().to_string();
            }
        }
    }
    ci.map(|c| c.0.ip().to_string()).unwrap_or_else(|| "127.0.0.1".into())
}

pub fn ip_allowed(ip: &str, list: &[String]) -> bool {
    let Ok(addr) = ip.parse::<IpAddr>() else { return false };
    if addr.is_loopback() {
        return true;
    }
    list.iter().any(|entry| cidr_contains(entry.trim(), addr))
}

fn cidr_contains(entry: &str, addr: IpAddr) -> bool {
    let (net, bits) = match entry.split_once('/') {
        Some((n, b)) => (n, b.parse::<u32>().ok()),
        None => (entry, None),
    };
    let Ok(net) = net.parse::<IpAddr>() else { return false };
    match (net, addr) {
        (IpAddr::V4(n), IpAddr::V4(a)) => {
            let bits = bits.unwrap_or(32).min(32);
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            (u32::from(n) & mask) == (u32::from(a) & mask)
        }
        (IpAddr::V6(n), IpAddr::V6(a)) => {
            let bits = bits.unwrap_or(128).min(128);
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            (u128::from(n) & mask) == (u128::from(a) & mask)
        }
        _ => false,
    }
}

// ------------------------------------------------------------------ permissions

pub fn role_rank(r: &str) -> u8 {
    match r {
        "admin" => 4,
        "editor" => 3,
        "commenter" => 2,
        "viewer" => 1,
        _ => 0,
    }
}

/// Caller's role in a space, or None if they cannot see it.
pub fn space_role(conn: &Connection, user: &User, space_id: &str) -> Option<String> {
    if user.is_admin() {
        return Some("admin".into());
    }
    let member: Option<String> = conn
        .query_row(
            "SELECT role FROM space_members WHERE space_id=?1 AND user_id=?2",
            params![space_id, user.id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    if let Some(m) = member {
        // guests are capped at editor and never administer spaces
        if user.role == "guest" && m == "admin" {
            return Some("editor".into());
        }
        return Some(m);
    }
    if user.role == "guest" {
        return None;
    }
    let default: Option<String> =
        conn.query_row("SELECT default_role FROM spaces WHERE id=?1", [space_id], |r| r.get(0)).optional().ok().flatten();
    default.filter(|d| d != "none")
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Access {
    pub view: bool,
    pub comment: bool,
    pub edit: bool,
    pub admin: bool,
    pub elevated: bool,
    pub restricted: bool,
}

pub fn ancestors(conn: &Connection, page_id: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = Some(page_id.to_string());
    while let Some(id) = cur {
        if out.contains(&id) || out.len() > 64 {
            break;
        }
        cur = conn
            .query_row("SELECT parent_id FROM pages WHERE id=?1", [&id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten();
        out.push(id);
    }
    out
}

pub fn page_access(conn: &Connection, user: &User, page_id: &str) -> Result<Access, AppError> {
    let space_id: String = conn.query_row("SELECT space_id FROM pages WHERE id=?1", [page_id], |r| r.get(0))?;
    let chain = ancestors(conn, page_id);
    let now = db::now();
    let mut elevated = |id: &str| -> Result<bool, AppError> {
        Ok(conn
            .query_row(
                "SELECT 1 FROM elevations WHERE user_id=?1 AND page_id=?2 AND expires_at>?3",
                params![user.id, id, now],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false))
    };
    let mut restrictions = |id: &str| -> Result<Vec<(String, bool)>, AppError> {
        let mut stmt = conn.prepare_cached("SELECT user_id, can_edit FROM page_restrictions WHERE page_id=?1")?;
        let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))?.filter_map(|x| x.ok()).collect();
        Ok(rows)
    };
    decide_access(user, &chain, || space_role(conn, user, &space_id), &mut elevated, &mut restrictions)
}

/// The access rules, given a page's ancestor chain (the page first). Shared by
/// [`page_access`] (one page, queried as it goes) and [`AccessBatch`] (many pages,
/// from data loaded up front), so both always agree.
fn decide_access<E>(
    user: &User,
    chain: &[String],
    role: impl FnOnce() -> Option<String>,
    elevated: &mut impl FnMut(&str) -> Result<bool, E>,
    restrictions: &mut impl FnMut(&str) -> Result<Vec<(String, bool)>, E>,
) -> Result<Access, E> {
    // break-glass elevation on this page or an ancestor overrides restrictions
    for id in chain {
        if elevated(id)? {
            return Ok(Access { view: true, comment: true, edit: true, admin: true, elevated: true, restricted: true });
        }
    }
    let Some(role) = role() else { return Ok(Access::default()) };
    let rank = role_rank(&role);
    let mut acc = Access { view: rank >= 1, comment: rank >= 2, edit: rank >= 3, admin: rank >= 4, ..Default::default() };
    for id in chain {
        let rows = restrictions(id)?;
        if rows.is_empty() {
            continue;
        }
        acc.restricted = true;
        match rows.iter().find(|(u, _)| u == &user.id) {
            None => return Ok(Access { restricted: true, ..Default::default() }),
            Some((_, can_edit)) => {
                if !can_edit {
                    acc.edit = false;
                    acc.admin = false;
                }
            }
        }
    }
    Ok(acc)
}

/// Access checks for many pages at once. Restrictions, elevations and space roles
/// are read once, and parent links are cached, instead of several queries per page
/// and per ancestor: with tens of thousands of pages (a big Notion import), checking
/// a space's page tree one page at a time held the database for seconds.
pub struct AccessBatch<'a> {
    conn: &'a Connection,
    user: &'a User,
    elevations: HashSet<String>,
    restrictions: HashMap<String, Vec<(String, bool)>>,
    roles: HashMap<String, Option<String>>,
    parents: HashMap<String, Option<String>>,
}

impl<'a> AccessBatch<'a> {
    pub fn new(conn: &'a Connection, user: &'a User) -> Self {
        let elevations = conn
            .prepare("SELECT page_id FROM elevations WHERE user_id=?1 AND expires_at>?2")
            .and_then(|mut s| s.query_map(params![user.id, db::now()], |r| r.get(0)).map(|it| it.filter_map(|x| x.ok()).collect()))
            .unwrap_or_default();
        let mut restrictions: HashMap<String, Vec<(String, bool)>> = HashMap::new();
        if let Ok(mut s) = conn.prepare("SELECT page_id, user_id, can_edit FROM page_restrictions") {
            if let Ok(rows) = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0))) {
                for (page, u, edit) in rows.flatten() {
                    restrictions.entry(page).or_default().push((u, edit));
                }
            }
        }
        AccessBatch { conn, user, elevations, restrictions, roles: HashMap::new(), parents: HashMap::new() }
    }

    /// Records parent links already known, so walking ancestors needs no queries.
    pub fn know(&mut self, pages: &[PageMeta]) {
        for p in pages {
            self.parents.insert(p.id.clone(), p.parent_id.clone());
        }
    }

    fn parent(&mut self, id: &str) -> Option<String> {
        if let Some(p) = self.parents.get(id) {
            return p.clone();
        }
        let p = self
            .conn
            .query_row("SELECT parent_id FROM pages WHERE id=?1", [id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten();
        self.parents.insert(id.to_string(), p.clone());
        p
    }

    /// Same walk as [`ancestors`].
    fn chain(&mut self, page_id: &str) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let mut cur = Some(page_id.to_string());
        while let Some(id) = cur {
            if out.contains(&id) || out.len() > 64 {
                break;
            }
            cur = self.parent(&id);
            out.push(id);
        }
        out
    }

    pub fn access(&mut self, page: &PageMeta) -> Access {
        let chain = self.chain(&page.id);
        let (conn, user) = (self.conn, self.user);
        let role = self.roles.entry(page.space_id.clone()).or_insert_with(|| space_role(conn, user, &page.space_id)).clone();
        let (elevations, restrictions) = (&self.elevations, &self.restrictions);
        decide_access::<std::convert::Infallible>(
            user,
            &chain,
            || role,
            &mut |id| Ok(elevations.contains(id)),
            &mut |id| Ok(restrictions.get(id).cloned().unwrap_or_default()),
        )
        .unwrap_or_default()
    }
}

pub fn require_view(conn: &Connection, user: &User, page_id: &str) -> Result<Access, AppError> {
    let a = page_access(conn, user, page_id)?;
    if !a.view {
        return Err(forbidden("You don't have access to this page"));
    }
    Ok(a)
}

pub fn require_edit(conn: &Connection, user: &User, page_id: &str) -> Result<Access, AppError> {
    let a = page_access(conn, user, page_id)?;
    if !a.edit {
        return Err(forbidden("You don't have permission to edit this page"));
    }
    Ok(a)
}

/// Space ids the user can see.
pub fn visible_spaces(conn: &Connection, user: &User) -> Vec<String> {
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM spaces WHERE archived=0")
        .and_then(|mut s| s.query_map([], |r| r.get(0)).map(|it| it.filter_map(|x| x.ok()).collect()))
        .unwrap_or_default();
    ids.into_iter().filter(|id| space_role(conn, user, id).is_some()).collect()
}

// ------------------------------------------------------------------ pages

pub const PAGE_COLS: &str = "id,space_id,parent_id,title,icon,kind,status,pos,archived,created_by,created_at,updated_at,updated_by,version,published_at";

pub fn page_row(r: &Row) -> rusqlite::Result<PageMeta> {
    Ok(PageMeta {
        id: r.get(0)?,
        space_id: r.get(1)?,
        parent_id: r.get(2)?,
        title: r.get(3)?,
        icon: r.get(4)?,
        kind: r.get(5)?,
        status: r.get(6)?,
        pos: r.get(7)?,
        archived: r.get::<_, i64>(8)? != 0,
        created_by: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        updated_by: r.get(12)?,
        version: r.get(13)?,
        published_at: r.get(14)?,
        labels: vec![],
        restricted: false,
    })
}

pub fn load_page(conn: &Connection, id: &str) -> Result<PageMeta, AppError> {
    let mut p = conn.query_row(&format!("SELECT {PAGE_COLS} FROM pages WHERE id=?1"), [id], page_row)?;
    p.labels = page_labels(conn, id);
    p.restricted = conn
        .query_row("SELECT 1 FROM page_restrictions WHERE page_id=?1 LIMIT 1", [id], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    Ok(p)
}

pub fn page_labels(conn: &Connection, id: &str) -> Vec<String> {
    conn.prepare_cached("SELECT label FROM labels WHERE page_id=?1 ORDER BY label")
        .and_then(|mut s| s.query_map([id], |r| r.get(0)).map(|it| it.filter_map(|x| x.ok()).collect()))
        .unwrap_or_default()
}

/// Query pages and keep only those the user can view.
pub fn query_pages(conn: &Connection, user: &User, where_sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<PageMeta> {
    let sql = format!("SELECT {PAGE_COLS} FROM pages WHERE {where_sql}");
    let pages: Vec<PageMeta> = conn
        .prepare(&sql)
        .and_then(|mut s| s.query_map(args, page_row).map(|it| it.filter_map(|x| x.ok()).collect()))
        .unwrap_or_default();
    if pages.is_empty() {
        return pages;
    }
    let mut batch = AccessBatch::new(conn, user);
    batch.know(&pages);
    let mut labels = labels_for(conn, &pages);
    pages
        .into_iter()
        .filter(|p| batch.access(p).view)
        .map(|mut p| {
            p.labels = labels.remove(&p.id).unwrap_or_default();
            p
        })
        .collect()
}

/// Labels of many pages in one pass (sorted, like [`page_labels`]).
fn labels_for(conn: &Connection, pages: &[PageMeta]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if pages.len() < 50 {
        for p in pages {
            let l = page_labels(conn, &p.id);
            if !l.is_empty() {
                out.insert(p.id.clone(), l);
            }
        }
        return out;
    }
    let want: HashSet<&str> = pages.iter().map(|p| p.id.as_str()).collect();
    if let Ok(mut s) = conn.prepare("SELECT page_id, label FROM labels ORDER BY label") {
        if let Ok(rows) = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for (id, l) in rows.flatten() {
                if want.contains(id.as_str()) {
                    out.entry(id).or_default().push(l);
                }
            }
        }
    }
    out
}

pub const BLOCK_COLS: &str = "id,page_id,pos,kind,text,props,ts,updated_by";

pub fn block_row(r: &Row) -> rusqlite::Result<Block> {
    Ok(Block {
        id: r.get(0)?,
        page_id: r.get(1)?,
        pos: r.get(2)?,
        kind: r.get(3)?,
        text: r.get(4)?,
        props: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(serde_json::json!({})),
        ts: r.get(6)?,
        updated_by: r.get(7)?,
    })
}

pub fn load_blocks(conn: &Connection, page_id: &str) -> Vec<Block> {
    conn.prepare_cached(&format!("SELECT {BLOCK_COLS} FROM blocks WHERE page_id=?1 AND deleted=0 ORDER BY pos"))
        .and_then(|mut s| s.query_map([page_id], block_row).map(|it| it.filter_map(|x| x.ok()).collect()))
        .unwrap_or_default()
}

pub fn touch_page(conn: &Connection, page_id: &str, user_id: &str) {
    let now = db::now();
    let _ = conn.execute("UPDATE pages SET updated_at=?2, updated_by=?3 WHERE id=?1", params![page_id, now, user_id]);
    // one edit event per user per page per minute for analytics
    let recent: bool = conn
        .query_row(
            "SELECT 1 FROM edits WHERE page_id=?1 AND user_id=?2 AND at>?3",
            params![page_id, user_id, now - 60_000],
            |_| Ok(true),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(false);
    if !recent {
        let _ = conn.execute("INSERT INTO edits(page_id,user_id,at) VALUES(?1,?2,?3)", params![page_id, user_id, now]);
    }
}

// ------------------------------------------------------------------ sanitizer

/// Keep only a small set of inline tags; strip attributes except safe href on <a>.
/// Notion's palette: text colors (`<span data-color>`) and highlights (`<mark data-color>`).
pub const TEXT_COLORS: &[&str] = &["gray", "brown", "orange", "yellow", "green", "blue", "purple", "pink", "red"];

pub fn sanitize_inline(html: &str) -> String {
    const ALLOWED: &[&str] = &["b", "strong", "i", "em", "u", "s", "strike", "code", "a", "mark", "br", "span", "sub", "sup"];
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end_rel) = rest[start..].find('>') else {
            out.push_str(&codex_core::text::escape_html(&rest[start..]));
            rest = "";
            break;
        };
        let tag = &rest[start + 1..start + end_rel];
        rest = &rest[start + end_rel + 1..];
        let closing = tag.starts_with('/');
        let body = tag.trim_start_matches('/');
        let name: String = body.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
        if !ALLOWED.contains(&name.as_str()) {
            continue;
        }
        if closing {
            out.push_str(&format!("</{name}>"));
        } else if name == "a" {
            let href = extract_attr(body, "href").unwrap_or_default();
            let safe = href.starts_with("http://") || href.starts_with("https://") || href.starts_with("#/") || href.starts_with("mailto:");
            if safe && href.starts_with("#/") {
                // in-app link (e.g. to another page): stay in the same tab
                out.push_str(&format!("<a href=\"{}\">", codex_core::text::escape_html(&href)));
            } else if safe {
                out.push_str(&format!(
                    "<a href=\"{}\" target=\"_blank\" rel=\"noopener\">",
                    codex_core::text::escape_html(&href)
                ));
            } else {
                out.push_str("<a>");
            }
        } else if name == "span" {
            // spans carry mention chips and text colors only
            match (extract_attr(body, "data-mention"), extract_attr(body, "data-color").filter(|c| TEXT_COLORS.contains(&c.as_str()))) {
                (Some(m), _) => out.push_str(&format!(
                    "<span class=\"mention\" data-mention=\"{}\" contenteditable=\"false\">",
                    codex_core::text::escape_html(&m)
                )),
                (None, Some(c)) => out.push_str(&format!("<span data-color=\"{c}\">")),
                (None, None) => out.push_str("<span>"),
            }
        } else if name == "mark" {
            match extract_attr(body, "data-color").filter(|c| TEXT_COLORS.contains(&c.as_str())) {
                Some(c) => out.push_str(&format!("<mark data-color=\"{c}\">")),
                None => out.push_str("<mark>"),
            }
        } else {
            out.push_str(&format!("<{name}>"));
        }
    }
    out.push_str(rest);
    out
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let idx = tag.find(&format!("{attr}="))?;
    let rest = &tag[idx + attr.len() + 1..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        Some(inner[..end].replace("&amp;", "&"))
    } else {
        Some(rest.split_whitespace().next()?.to_string())
    }
}

// ------------------------------------------------------------------ audit (hash chained)

pub fn audit(conn: &Connection, actor: &str, action: &str, target: &str, detail: &str, ip: &str) {
    let prev: String = conn
        .query_row("SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1", [], |r| r.get(0))
        .unwrap_or_else(|_| "genesis".into());
    let at = db::now();
    let hash = audit_hash(&prev, at, actor, action, target, detail, ip);
    let _ = conn.execute(
        "INSERT INTO audit_log(at,actor,action,target,detail,ip,prev_hash,hash) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![at, actor, action, target, detail, ip, prev, hash],
    );
}

pub fn audit_hash(prev: &str, at: i64, actor: &str, action: &str, target: &str, detail: &str, ip: &str) -> String {
    let mut h = Sha256::new();
    for part in [prev, &at.to_string(), actor, action, target, detail, ip] {
        h.update(part.as_bytes());
        h.update([0x1f]);
    }
    hex::encode(h.finalize())
}

// ------------------------------------------------------------------ notifications

pub fn notify(conn: &Connection, user_id: &str, kind: &str, title: &str, body: &str, link: &str) {
    let _ = conn.execute(
        "INSERT INTO notifications(id,user_id,kind,title,body,link,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![db::uid(), user_id, kind, title, body, link, db::now()],
    );
    crate::mail::on_notification(conn, user_id, kind, title, body, link);
}

/// People following a page: those who starred it or chose Watch (including by commenting).
pub fn watchers(conn: &Connection, page_id: &str) -> Vec<String> {
    conn.prepare("SELECT user_id FROM stars WHERE page_id=?1 UNION SELECT user_id FROM watches WHERE page_id=?1")
        .and_then(|mut s| s.query_map([page_id], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default()
}

/// Find @handle mentions in plain text or mention chips.
pub fn mentioned_users(conn: &Connection, text: &str) -> Vec<String> {
    let re = regex::Regex::new(r"@([A-Za-z0-9_.\-]+)").unwrap();
    let mut out = vec![];
    for cap in re.captures_iter(text) {
        let handle = cap[1].trim_end_matches('.').to_lowercase();
        if let Ok(id) = conn.query_row("SELECT id FROM users WHERE lower(handle)=?1", [&handle], |r| r.get::<_, String>(0)) {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

#[cfg(test)]
mod access_tests {
    use super::*;
    use rand::{rngs::StdRng, Rng, SeedableRng};

    fn user(id: &str, role: &str) -> User {
        User { id: id.into(), role: role.into(), ..Default::default() }
    }

    /// Random spaces, page trees, memberships, restrictions and elevations.
    fn random_workspace(rng: &mut StdRng) -> Connection {
        let conn = db::open(std::path::Path::new(":memory:")).unwrap();
        for (i, def) in ["editor", "viewer", "none"].iter().enumerate() {
            conn.execute("INSERT INTO spaces(id,key,name,default_role,created_at) VALUES(?1,?1,?1,?2,0)", params![format!("s{i}"), def])
                .unwrap();
        }
        for (i, u) in ["admin", "member", "guest", "other"].iter().enumerate() {
            conn.execute(
                "INSERT INTO users(id,email,name,handle,role,color,created_at) VALUES(?1,?2,?1,?1,?1,'#fff',0)",
                params![u, format!("{i}@x.io")],
            )
            .unwrap();
        }
        for u in ["member", "guest"] {
            for s in 0..3 {
                let role = ["admin", "editor", "commenter", "viewer", ""][rng.gen_range(0..5)];
                if !role.is_empty() {
                    conn.execute("INSERT INTO space_members(space_id,user_id,role) VALUES(?1,?2,?3)", params![format!("s{s}"), u, role]).unwrap();
                }
            }
        }
        let mut ids: Vec<(String, usize)> = vec![];
        for i in 0..150 {
            let s = rng.gen_range(0..3);
            let siblings: Vec<&String> = ids.iter().filter(|(_, sp)| *sp == s).map(|(id, _)| id).collect();
            let parent = (!siblings.is_empty() && rng.gen_bool(0.8)).then(|| siblings[rng.gen_range(0..siblings.len())].clone());
            let id = format!("p{i}");
            conn.execute(
                "INSERT INTO pages(id,space_id,parent_id,title,created_by,created_at,updated_by,updated_at) VALUES(?1,?2,?3,?1,'x',0,'x',0)",
                params![id, format!("s{s}"), parent],
            )
            .unwrap();
            ids.push((id, s));
        }
        for (id, _) in &ids {
            if rng.gen_bool(0.08) {
                for u in ["member", "guest", "admin", "other"] {
                    if rng.gen_bool(0.4) {
                        conn.execute("INSERT INTO page_restrictions(page_id,user_id,can_edit) VALUES(?1,?2,?3)", params![id, u, rng.gen_bool(0.5) as i64])
                            .unwrap();
                    }
                }
            }
            if rng.gen_bool(0.03) {
                let exp = if rng.gen_bool(0.5) { db::now() + 60_000 } else { 1 };
                conn.execute(
                    "INSERT INTO elevations(id,user_id,page_id,justification,granted_at,expires_at) VALUES(?1,'member',?2,'',0,?3)",
                    params![format!("e{id}"), id, exp],
                )
                .unwrap();
            }
        }
        conn
    }

    #[test]
    fn batch_access_matches_page_access() {
        for seed in 0..12 {
            let mut rng = StdRng::seed_from_u64(seed);
            let conn = random_workspace(&mut rng);
            let pages: Vec<PageMeta> = conn
                .prepare(&format!("SELECT {PAGE_COLS} FROM pages"))
                .unwrap()
                .query_map([], page_row)
                .unwrap()
                .map(|x| x.unwrap())
                .collect();
            for u in [user("admin", "admin"), user("member", "member"), user("guest", "guest")] {
                // with and without parent links known up front
                for know in [true, false] {
                    let mut batch = AccessBatch::new(&conn, &u);
                    if know {
                        batch.know(&pages);
                    }
                    for p in &pages {
                        let one = page_access(&conn, &u, &p.id).unwrap();
                        let many = batch.access(p);
                        assert_eq!(
                            (one.view, one.comment, one.edit, one.admin, one.elevated, one.restricted),
                            (many.view, many.comment, many.edit, many.admin, many.elevated, many.restricted),
                            "seed {seed}, user {}, page {}",
                            u.id,
                            p.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn query_pages_keeps_labels_and_filters_restricted() {
        let conn = db::open(std::path::Path::new(":memory:")).unwrap();
        conn.execute("INSERT INTO spaces(id,key,name,created_at) VALUES('s','S','S',0)", []).unwrap();
        for i in 0..120 {
            conn.execute(
                "INSERT INTO pages(id,space_id,parent_id,title,pos,created_by,created_at,updated_by,updated_at) VALUES(?1,'s',NULL,?1,?2,'x',0,'x',0)",
                params![format!("p{i}"), i as f64],
            )
            .unwrap();
        }
        conn.execute("INSERT INTO labels(page_id,label) VALUES('p3','zeta'),('p3','alpha'),('p100','x')", []).unwrap();
        conn.execute("INSERT INTO page_restrictions(page_id,user_id,can_edit) VALUES('p5','someone',1)", []).unwrap();
        let pages = query_pages(&conn, &user("member", "member"), "space_id=?1 ORDER BY pos", &[&"s"]);
        assert_eq!(pages.len(), 119);
        assert!(pages.iter().all(|p| p.id != "p5"));
        assert_eq!(pages.iter().find(|p| p.id == "p3").unwrap().labels, ["alpha", "zeta"]);
        assert_eq!(pages.iter().find(|p| p.id == "p100").unwrap().labels, ["x"]);
        assert!(pages.iter().find(|p| p.id == "p7").unwrap().labels.is_empty());
    }
}
