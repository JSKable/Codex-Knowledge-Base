use crate::{api_comments, api_db, api_spaces, common::*, db, S};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use codex_core::*;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Map, Value};

fn announcements_list(conn: &rusqlite::Connection) -> Vec<Announcement> {
    conn.prepare(
        "SELECT a.id,a.title,a.body,a.severity,COALESCE(u.name,'Admin'),a.created_at,a.pinned FROM announcements a LEFT JOIN users u ON u.id=a.author_id
         ORDER BY a.pinned DESC, a.created_at DESC LIMIT 20",
    )
    .and_then(|mut s| {
        s.query_map([], |r| {
            Ok(Announcement {
                id: r.get(0)?,
                title: r.get(1)?,
                body: r.get(2)?,
                severity: r.get(3)?,
                author_name: r.get(4)?,
                created_at: r.get(5)?,
                pinned: r.get::<_, i64>(6)? != 0,
            })
        })
        .map(|it| it.flatten().collect())
    })
    .unwrap_or_default()
}

pub fn feed(conn: &rusqlite::Connection, user: &User, limit: usize) -> Vec<Activity> {
    let pages = query_pages(conn, user, "archived=0 ORDER BY updated_at DESC LIMIT 120", &[]);
    pages
        .into_iter()
        .take(limit)
        .map(|p| {
            let space_name: String = conn.query_row("SELECT name FROM spaces WHERE id=?1", [&p.space_id], |r| r.get(0)).unwrap_or_default();
            let action = if p.created_at + 120_000 >= p.updated_at {
                "created"
            } else if p.published_at + 5_000 >= p.updated_at && p.published_at > 0 {
                "published"
            } else {
                "edited"
            };
            Activity { who: user_name(conn, &p.updated_by), page_id: p.id, title: p.title, kind: p.kind, space_name, action: action.into(), at: p.updated_at }
        })
        .collect()
}

pub async fn home(State(st): State<S>, a: Auth) -> R<HomeData> {
    let conn = st.db();
    let u = &a.user;
    let drafts = query_pages(
        &conn,
        u,
        "archived=0 AND (status='draft' OR kind='live' OR updated_at>published_at+60000) AND id IN (SELECT DISTINCT page_id FROM edits WHERE user_id=?1) ORDER BY updated_at DESC LIMIT 12",
        &[&u.id],
    );
    let starred = query_pages(&conn, u, "archived=0 AND id IN (SELECT page_id FROM stars WHERE user_id=?1) ORDER BY title", &[&u.id]);
    let recent = query_pages(
        &conn,
        u,
        "archived=0 AND id IN (SELECT page_id FROM views WHERE user_id=?1 GROUP BY page_id ORDER BY MAX(at) DESC LIMIT 12)",
        &[&u.id],
    );
    let followups = api_comments::query_comments(&conn, u, "c.assignee_id=?1 AND c.done=0 ORDER BY c.created_at DESC LIMIT 20", &[&u.id]);
    Ok(Json(HomeData { drafts, starred, recent, feed: feed(&conn, u, 25), followups, announcements: announcements_list(&conn) }))
}

pub async fn portal(State(st): State<S>, a: Auth) -> R<PortalData> {
    let conn = st.db();
    let since = db::now() - 30 * 86_400_000;
    let mut stmt = conn.prepare("SELECT page_id, COUNT(*) c FROM views WHERE at>?1 GROUP BY page_id ORDER BY c DESC LIMIT 30")?;
    let top: Vec<(String, i64)> = stmt.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
    let mut popular = vec![];
    for (id, c) in top {
        if popular.len() >= 8 {
            break;
        }
        if page_access(&conn, &a.user, &id).map(|x| x.view).unwrap_or(false) {
            if let Ok(p) = load_page(&conn, &id) {
                if !p.archived {
                    popular.push((p, c));
                }
            }
        }
    }
    let new_pages = query_pages(&conn, &a.user, "archived=0 ORDER BY created_at DESC LIMIT 8", &[]);
    Ok(Json(PortalData { announcements: announcements_list(&conn), spaces: api_spaces::list_spaces(&conn, &a.user), popular, new_pages }))
}

pub async fn announcements(State(st): State<S>, _a: Auth) -> R<Vec<Announcement>> {
    Ok(Json(announcements_list(&st.db())))
}

pub async fn create_announcement(State(st): State<S>, a: Auth, Json(n): Json<Announcement>) -> R<Announcement> {
    require_admin(&a)?;
    let conn = st.db();
    let id = db::uid();
    let sev = if ["info", "notice", "critical"].contains(&n.severity.as_str()) { n.severity.clone() } else { "info".into() };
    conn.execute(
        "INSERT INTO announcements(id,title,body,severity,author_id,created_at,pinned) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![id, n.title, n.body, sev, a.user.id, db::now(), n.pinned as i64],
    )?;
    if sev == "critical" {
        let ids: Vec<String> = conn.prepare("SELECT id FROM users WHERE disabled=0")?.query_map([], |r| r.get(0))?.flatten().collect();
        for u in ids {
            notify(&conn, &u, "announcement", &format!("🚨 {}", n.title), &n.body, "#/portal");
        }
    }
    audit(&conn, &a.user.id, "announcement.create", &id, &n.title, &a.ip);
    Ok(Json(announcements_list(&conn).into_iter().find(|x| x.id == id).unwrap_or_default()))
}

pub async fn delete_announcement(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    require_admin(&a)?;
    st.db().execute("DELETE FROM announcements WHERE id=?1", [&id])?;
    ok()
}

pub async fn notifications(State(st): State<S>, a: Auth) -> R<Vec<Notification>> {
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT id,kind,title,body,link,created_at,read FROM notifications WHERE user_id=?1 ORDER BY created_at DESC LIMIT 60")?;
    let rows = stmt
        .query_map([&a.user.id], |r| {
            Ok(Notification { id: r.get(0)?, kind: r.get(1)?, title: r.get(2)?, body: r.get(3)?, link: r.get(4)?, created_at: r.get(5)?, read: r.get::<_, i64>(6)? != 0 })
        })?
        .flatten()
        .collect();
    Ok(Json(rows))
}

/// The pages you starred, for the sidebar's Favorites.
pub async fn favorites(State(st): State<S>, a: Auth) -> R<Vec<PageMeta>> {
    let conn = st.db();
    Ok(Json(query_pages(&conn, &a.user, "archived=0 AND id IN (SELECT page_id FROM stars WHERE user_id=?1) ORDER BY title", &[&a.user.id])))
}

/// Mark notifications as read: one (`{"id": …}`) or, with no id, all of them.
pub async fn mark_read(State(st): State<S>, a: Auth, body: Option<Json<Value>>) -> R<Value> {
    let id = body.as_ref().and_then(|b| b.get("id")).and_then(|v| v.as_str()).map(str::to_string);
    let conn = st.db();
    match id {
        Some(id) => conn.execute("UPDATE notifications SET read=1 WHERE user_id=?1 AND id=?2", rusqlite::params![a.user.id, id])?,
        None => conn.execute("UPDATE notifications SET read=1 WHERE user_id=?1", [&a.user.id])?,
    };
    ok()
}

fn daily(conn: &rusqlite::Connection, sql: &str, since: i64) -> Vec<(String, i64)> {
    let rows: Vec<(String, i64)> = conn
        .prepare(sql)
        .and_then(|mut s| s.query_map([since], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    fill_days(conn, rows, 30)
}

/// Zero-fill a sparse (YYYY-MM-DD, n) series so charts show every day of the window.
pub fn fill_days(conn: &rusqlite::Connection, rows: Vec<(String, i64)>, days: i64) -> Vec<(String, i64)> {
    (0..days)
        .rev()
        .filter_map(|i| conn.query_row(&format!("SELECT date('now','-{i} day')"), [], |r| r.get::<_, String>(0)).ok())
        .map(|d| {
            let n = rows.iter().find(|r| r.0 == d).map(|r| r.1).unwrap_or(0);
            (d, n)
        })
        .collect()
}

pub async fn analytics(State(st): State<S>, a: Auth) -> R<OrgStats> {
    require_admin(&a)?;
    let conn = st.db();
    let now = db::now();
    let since = now - 30 * 86_400_000;
    let users: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE disabled=0", [], |r| r.get(0))?;
    let active_7d: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT user_id) FROM (SELECT user_id, at FROM views UNION ALL SELECT user_id, at FROM edits) WHERE at>?1",
        [now - 7 * 86_400_000],
        |r| r.get(0),
    )?;
    let pages: i64 = conn.query_row("SELECT COUNT(*) FROM pages WHERE archived=0", [], |r| r.get(0))?;
    let views_30d: i64 = conn.query_row("SELECT COUNT(*) FROM views WHERE at>?1", [since], |r| r.get(0))?;
    let daily_views = daily(&conn, "SELECT date(at/1000,'unixepoch') d, COUNT(*) FROM views WHERE at>?1 GROUP BY d ORDER BY d", since);
    let daily_edits = daily(&conn, "SELECT date(at/1000,'unixepoch') d, COUNT(*) FROM edits WHERE at>?1 GROUP BY d ORDER BY d", since);
    let daily_active = daily(
        &conn,
        "SELECT d, COUNT(DISTINCT user_id) FROM (SELECT date(at/1000,'unixepoch') d, user_id FROM views WHERE at>?1 UNION ALL SELECT date(at/1000,'unixepoch') d, user_id FROM edits WHERE at>?1) GROUP BY d ORDER BY d",
        since,
    );
    let mut spaces = vec![];
    let list: Vec<(String, String, String)> = conn.prepare("SELECT id,name,icon FROM spaces WHERE archived=0 ORDER BY name")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.flatten().collect();
    for (id, name, icon) in list {
        let q = |sql: &str| -> i64 { conn.query_row(sql, params![id, since], |r| r.get(0)).unwrap_or(0) };
        spaces.push(SpaceStats {
            pages: q("SELECT COUNT(*) FROM pages WHERE space_id=?1 AND archived=0 AND ?2=?2"),
            created_30d: q("SELECT COUNT(*) FROM pages WHERE space_id=?1 AND created_at>?2"),
            views_30d: q("SELECT COUNT(*) FROM views v JOIN pages p ON p.id=v.page_id WHERE p.space_id=?1 AND v.at>?2"),
            unique_30d: q("SELECT COUNT(DISTINCT v.user_id) FROM views v JOIN pages p ON p.id=v.page_id WHERE p.space_id=?1 AND v.at>?2"),
            comments_30d: q("SELECT COUNT(*) FROM comments c JOIN pages p ON p.id=c.page_id WHERE p.space_id=?1 AND c.created_at>?2"),
            archived_30d: q("SELECT COUNT(*) FROM pages WHERE space_id=?1 AND archived=1 AND archived_at>?2"),
            archived_total: q("SELECT COUNT(*) FROM pages WHERE space_id=?1 AND archived=1 AND ?2=?2"),
            space_id: id,
            name,
            icon,
        });
    }
    let top_pages: Vec<(String, String, i64)> = conn
        .prepare("SELECT p.id, p.title, COUNT(*) c FROM views v JOIN pages p ON p.id=v.page_id WHERE v.at>?1 GROUP BY p.id ORDER BY c DESC LIMIT 10")?
        .query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .flatten()
        .collect();
    Ok(Json(OrgStats { users, active_7d, pages, views_30d, daily_views, daily_active, daily_edits, spaces, top_pages }))
}

// ---------------------------------------------------------------- link unfurling

#[derive(Deserialize)]
pub struct UnfurlQ {
    url: String,
}

async fn is_public_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    let port = url.port_or_known_default().unwrap_or(443);
    match tokio::net::lookup_host((host, port)).await {
        Ok(addrs) => {
            let addrs: Vec<_> = addrs.collect();
            !addrs.is_empty()
                && addrs.iter().all(|a| match a.ip() {
                    std::net::IpAddr::V4(v) => !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.octets()[0] == 100 && v.octets()[1] >= 64 && v.octets()[1] < 128),
                    std::net::IpAddr::V6(v) => !(v.is_loopback() || v.is_unspecified() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80),
                })
        }
        Err(_) => false,
    }
}

fn meta(html: &str, key: &str) -> Option<String> {
    let re = regex::Regex::new(&format!(r#"(?is)<meta[^>]+(?:property|name)=["']{key}["'][^>]*>"#)).ok()?;
    let tag = re.find(html)?.as_str();
    let c = regex::Regex::new(r#"(?is)content=["']([^"']*)["']"#).ok()?;
    c.captures(tag).map(|m| m[1].trim().to_string())
}

pub async fn unfurl(State(st): State<S>, _a: Auth, Query(q): Query<UnfurlQ>) -> R<Unfurl> {
    let url = reqwest::Url::parse(q.url.trim()).map_err(|_| bad("Invalid URL"))?;
    if !matches!(url.scheme(), "http" | "https") || !is_public_host(&url).await {
        return Err(bad("Only public http(s) links can be previewed"));
    }
    let site = url.host_str().unwrap_or("").trim_start_matches("www.").to_string();
    let mut out = Unfurl { url: url.to_string(), title: site.clone(), site: site.clone(), ..Default::default() };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(6))
        .user_agent("Codex/0.1 (+link-preview)")
        .build()
        .map_err(|e| bad(e.to_string()))?;
    if let Ok(mut res) = client.get(url.clone()).send().await {
        let mut buf: Vec<u8> = vec![];
        while let Ok(Some(chunk)) = res.chunk().await {
            buf.extend_from_slice(&chunk);
            if buf.len() > 512 * 1024 {
                break;
            }
        }
        let html = String::from_utf8_lossy(&buf);
        let title_re = regex::Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap();
        if let Some(t) = meta(&html, "og:title").or_else(|| title_re.captures(&html).map(|c| c[1].trim().to_string())) {
            out.title = html_unescape(&t);
        }
        if let Some(d) = meta(&html, "og:description").or_else(|| meta(&html, "description")) {
            out.description = html_unescape(&d);
        }
        if let Some(i) = meta(&html, "og:image") {
            if i.starts_with("https://") {
                out.image = i;
            }
        }
        if let Some(s) = meta(&html, "og:site_name") {
            out.site = html_unescape(&s);
        }
    }
    let _ = st;
    Ok(Json(out))
}

fn html_unescape(s: &str) -> String {
    codex_core::text::strip_html(s).chars().take(300).collect()
}

// ---------------------------------------------------------------- cross-tool tasks

pub async fn integrations(State(st): State<S>, _a: Auth) -> R<Vec<Integration>> {
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT id,name,kind,url,created_at FROM integrations ORDER BY name")?;
    let rows = stmt
        .query_map([], |r| Ok(Integration { id: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, url: r.get(3)?, created_at: r.get(4)? }))?
        .flatten()
        .collect();
    Ok(Json(rows))
}

pub async fn add_integration(State(st): State<S>, a: Auth, Json(i): Json<Integration>) -> R<Integration> {
    require_admin(&a)?;
    if !i.url.starts_with("https://") && !i.url.starts_with("http://") {
        return Err(bad("Webhook URL must start with http(s)://"));
    }
    let conn = st.db();
    let id = db::uid();
    let now = db::now();
    conn.execute("INSERT INTO integrations(id,name,kind,url,created_at) VALUES(?1,?2,?3,?4,?5)", params![id, i.name, i.kind, i.url, now])?;
    audit(&conn, &a.user.id, "integration.add", &id, &i.name, &a.ip);
    Ok(Json(Integration { id, created_at: now, ..i }))
}

pub async fn delete_integration(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    require_admin(&a)?;
    let conn = st.db();
    conn.execute("DELETE FROM integrations WHERE id=?1", [&id])?;
    audit(&conn, &a.user.id, "integration.remove", &id, "", &a.ip);
    ok()
}

#[derive(Deserialize)]
pub struct NewTask {
    page_id: String,
    quote: String,
    title: String,
    integration_id: Option<String>,
    db_id: Option<String>,
}

/// Turn a highlighted passage into a tracked work item — either a row in a Codex database or
/// an issue in an external tool via its webhook. The link is kept on the page.
pub async fn create_task(State(st): State<S>, a: Auth, Json(n): Json<NewTask>) -> R<TaskLink> {
    let (page_title, integration) = {
        let conn = st.db();
        let acc = require_view(&conn, &a.user, &n.page_id)?;
        if !acc.comment {
            return Err(forbidden("Comment permission required"));
        }
        let t: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&n.page_id], |r| r.get(0))?;
        let i = match &n.integration_id {
            Some(id) => Some(conn.query_row("SELECT id,name,kind,url,created_at FROM integrations WHERE id=?1", [id], |r| {
                Ok(Integration { id: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, url: r.get(3)?, created_at: r.get(4)? })
            })?),
            None => None,
        };
        (t, i)
    };
    let source_url = format!("{}/#/page/{}", st.cfg.public_url, n.page_id);
    let (integration_name, external_url, status) = if let Some(i) = integration {
        let payload = json!({
            "title": n.title, "description": format!("{}\n\nFrom “{}”: {}", n.quote, page_title, source_url),
            "source": {"page_id": n.page_id, "url": source_url}, "requested_by": a.user.email,
        });
        match st.http.post(&i.url).json(&payload).send().await {
            Ok(res) if res.status().is_success() => {
                let v: Value = res.json().await.unwrap_or(json!({}));
                let url = v["url"].as_str().or(v["html_url"].as_str()).unwrap_or(&i.url).to_string();
                (i.name, url, "open".to_string())
            }
            Ok(res) => (i.name, i.url, format!("failed ({})", res.status())),
            Err(e) => (i.name, i.url, format!("failed ({e})")),
        }
    } else {
        let db_id = n.db_id.clone().ok_or_else(|| bad("Pick a database or integration"))?;
        let conn = st.db();
        require_edit(&conn, &a.user, &db_id)?;
        let props = api_db::load_props(&conn, &db_id);
        let mut vals = Map::new();
        if let Some(p) = props.iter().find(|p| p.kind == "title") {
            vals.insert(p.id.clone(), json!(n.title));
        }
        if let Some(p) = props.iter().find(|p| p.kind == "text") {
            vals.insert(p.id.clone(), json!(format!("“{}” — from {}", n.quote, page_title)));
        }
        if let Some(p) = props.iter().find(|p| p.kind == "person") {
            vals.insert(p.id.clone(), json!(a.user.id));
        }
        if let Some(p) = props.iter().find(|p| p.kind == "select" && p.name.to_lowercase().contains("status")) {
            if let Some(first) = p.options["options"].as_array().and_then(|x| x.first()).and_then(|o| o["name"].as_str()) {
                vals.insert(p.id.clone(), json!(first));
            }
        }
        let rid = api_db::insert_row(&conn, &db_id, &vals, &a.user.id)?;
        api_db::refresh_summaries(&st, &conn, &rid);
        crate::realtime::publish(&st, &db_id, WsMsg::DbChanged { from: String::new() });
        let name: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&db_id], |r| r.get(0))?;
        (name, format!("#/page/{db_id}?row={rid}"), "open".to_string())
    };
    let conn = st.db();
    let link = TaskLink {
        id: db::uid(),
        page_id: n.page_id.clone(),
        quote: n.quote.clone(),
        title: n.title.clone(),
        integration: integration_name,
        external_url,
        status,
        created_at: db::now(),
    };
    conn.execute(
        "INSERT INTO task_links(id,page_id,quote,title,integration,external_url,status,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![link.id, link.page_id, link.quote, link.title, link.integration, link.external_url, link.status, link.created_at],
    )?;
    Ok(Json(link))
}

pub async fn page_tasks(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<TaskLink>> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let mut stmt = conn.prepare("SELECT id,page_id,quote,title,integration,external_url,status,created_at FROM task_links WHERE page_id=?1 ORDER BY created_at DESC")?;
    let rows = stmt
        .query_map([&id], |r| {
            Ok(TaskLink { id: r.get(0)?, page_id: r.get(1)?, quote: r.get(2)?, title: r.get(3)?, integration: r.get(4)?, external_url: r.get(5)?, status: r.get(6)?, created_at: r.get(7)? })
        })?
        .flatten()
        .collect();
    Ok(Json(rows))
}
