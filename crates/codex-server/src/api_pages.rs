use crate::{api_db, api_spaces::load_space, automation, common::*, db, realtime, search, templates, S};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use codex_core::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

/// `GET /api/templates/{id}/preview`: the blocks a page template starts with.
pub async fn template_preview(_a: Auth, Path(id): Path<String>) -> R<Vec<Block>> {
    if !templates::list().iter().any(|t| t.id == id) {
        return Err(not_found());
    }
    let blocks = templates::page_blocks(&id)
        .into_iter()
        .enumerate()
        .map(|(i, (kind, text, props))| Block { id: format!("tp{i}"), pos: i as f64, kind, text, props, ..Default::default() })
        .collect();
    Ok(Json(blocks))
}

pub async fn templates(_a: Auth) -> R<Vec<Template>> {
    Ok(Json(templates::list()))
}

pub async fn all_labels(State(st): State<S>, _a: Auth) -> R<Vec<(String, i64)>> {
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT label, COUNT(*) FROM labels GROUP BY label ORDER BY COUNT(*) DESC, label")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(|x| x.ok()).collect();
    Ok(Json(rows))
}

pub fn insert_block(conn: &Connection, page_id: &str, pos: f64, kind: &str, text: &str, props: &Value, user: &str) -> rusqlite::Result<String> {
    let id = db::uid();
    conn.execute(
        "INSERT INTO blocks(id,page_id,pos,kind,text,props,ts,updated_by) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, page_id, pos, kind, text, props.to_string(), db::now(), user],
    )?;
    Ok(id)
}

pub fn create_page_tx(conn: &Connection, user: &User, n: &NewPage) -> Result<String, AppError> {
    let role = space_role(conn, user, &n.space_id).ok_or_else(|| forbidden("No access to space"))?;
    if role_rank(&role) < 3 {
        return Err(forbidden("You need edit permission in this space"));
    }
    if let Some(parent) = &n.parent_id {
        require_edit(conn, user, parent)?;
    }
    let kind = match n.kind.as_str() {
        "live" | "whiteboard" | "database" => n.kind.clone(),
        _ => "page".into(),
    };
    let max_pos: f64 = conn
        .query_row(
            "SELECT COALESCE(MAX(pos),0) FROM pages WHERE space_id=?1 AND parent_id IS ?2",
            params![n.space_id, n.parent_id],
            |r| r.get(0),
        )
        .unwrap_or(0.0);
    let id = db::uid();
    let now = db::now();
    let tpl = n.template.clone().unwrap_or_default();
    let icon = templates::list().into_iter().find(|t| t.id == tpl && t.id != "blank").map(|t| t.icon).unwrap_or_default();
    let title = if n.title.trim().is_empty() { "Untitled".to_string() } else { n.title.trim().to_string() };
    conn.execute(
        "INSERT INTO pages(id,space_id,parent_id,title,icon,kind,status,pos,created_by,created_at,updated_by,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,'draft',?7,?8,?9,?8,?9)",
        params![id, n.space_id, n.parent_id, title, icon, kind, max_pos + 1024.0, user.id, now],
    )?;
    match kind.as_str() {
        "page" | "live" => {
            for (i, (k, text, props)) in templates::page_blocks(&tpl).into_iter().enumerate() {
                insert_block(conn, &id, (i as f64 + 1.0) * 1024.0, &k, &text, &props, &user.id)?;
            }
        }
        "whiteboard" => {
            let els = templates::board_elements(&tpl);
            let mut ids = vec![];
            for (i, (k, x, y, w, h, text, color, mut props)) in els.into_iter().enumerate() {
                let eid = db::uid();
                if k == "arrow" {
                    let from = props["from"].as_u64().unwrap_or(0) as usize;
                    let to = props["to"].as_u64().unwrap_or(0) as usize;
                    props = json!({"from": ids.get(from).cloned().unwrap_or_default(), "to": ids.get(to).cloned().unwrap_or_default()});
                }
                let z = if k == "frame" { i as f64 - 1000.0 } else { i as f64 };
                conn.execute(
                    "INSERT INTO wb_elements(id,page_id,kind,x,y,w,h,text,color,props,z,ts) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                    params![eid, id, k, x, y, w, h, text, color, props.to_string(), z, now],
                )?;
                ids.push(eid);
            }
        }
        "database" => {
            let tpl = if tpl.is_empty() { "db-tasks".to_string() } else { tpl };
            for (i, (name, k, opts)) in templates::db_props(&tpl).into_iter().enumerate() {
                conn.execute(
                    "INSERT INTO db_props(id,db_id,name,kind,options,pos) VALUES(?1,?2,?3,?4,?5,?6)",
                    params![db::uid(), id, name, k, opts.to_string(), (i as f64 + 1.0) * 1024.0],
                )?;
            }
            let _ = conn.execute("UPDATE pages SET props=?2 WHERE id=?1", params![id, json!({"view":"table"}).to_string()]);
        }
        _ => {}
    }
    touch_page(conn, &id, &user.id);
    search::reindex(conn, &id);
    Ok(id)
}

pub async fn create(State(st): State<S>, a: Auth, Json(n): Json<NewPage>) -> R<PageMeta> {
    let conn = st.db();
    let id = create_page_tx(&conn, &a.user, &n)?;
    automation::fire(&st, &conn, "page_created", &id, &a.user.id, "");
    if let Some(parent) = &n.parent_id {
        realtime::publish(&st, parent, WsMsg::Reload { from: String::new() });
    }
    Ok(Json(load_page(&conn, &id)?))
}

pub fn latest_snapshot(conn: &Connection, page_id: &str) -> Option<Vec<Block>> {
    conn.query_row(
        "SELECT snapshot FROM page_versions WHERE page_id=?1 ORDER BY version DESC LIMIT 1",
        [page_id],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .and_then(|s| serde_json::from_str(&s).ok())
}

pub fn page_full(conn: &Connection, user: &User, id: &str, acc: Access) -> Result<PageFull, AppError> {
    let meta = load_page(conn, id)?;
    let space = load_space(conn, user, &meta.space_id).unwrap_or_default();
    let mut crumbs = vec![];
    for aid in ancestors(conn, id).into_iter().skip(1) {
        if let Ok(t) = conn.query_row("SELECT title FROM pages WHERE id=?1", [&aid], |r| r.get::<_, String>(0)) {
            crumbs.push(Crumb { id: aid, title: t });
        }
    }
    crumbs.reverse();
    let children = query_pages(conn, user, "parent_id=?1 AND archived=0 ORDER BY pos", &[&id]);
    let starred = conn
        .query_row("SELECT 1 FROM stars WHERE user_id=?1 AND page_id=?2", params![user.id, id], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    let published = if meta.kind == "page" && meta.version > 0 { latest_snapshot(conn, id) } else { None };
    let layout = conn
        .query_row("SELECT json_extract(props,'$.width'), json_extract(props,'$.cover') FROM pages WHERE id=?1", [id], |r| {
            Ok(PageLayout { width: r.get::<_, Option<String>>(0)?.unwrap_or_default(), cover: r.get::<_, Option<String>>(1)?.unwrap_or_default() })
        })
        .unwrap_or_default();
    let watching = conn
        .query_row("SELECT 1 FROM watches WHERE page_id=?1 AND user_id=?2", params![id, user.id], |_| Ok(()))
        .is_ok();
    Ok(PageFull {
        watching,
        layout,
        blocks: load_blocks(conn, id),
        published,
        can_edit: acc.edit && !meta.archived,
        can_comment: acc.comment,
        can_admin: acc.admin,
        starred,
        crumbs,
        children,
        author_name: user_name(conn, &meta.created_by),
        editor_name: user_name(conn, &meta.updated_by),
        elevated: acc.elevated,
        space,
        meta,
    })
}

pub async fn get_page(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<PageFull> {
    let conn = st.db();
    let acc = page_access(&conn, &a.user, &id)?;
    if !acc.view {
        // tell the client whether a break-glass request is possible
        let msg = if a.user.is_admin() && acc.restricted { "restricted:elevate" } else { "You don't have access to this page" };
        return Err(forbidden(msg));
    }
    Ok(Json(page_full(&conn, &a.user, &id, acc)?))
}

#[derive(Deserialize)]
pub struct PageUpdate {
    title: Option<String>,
    icon: Option<String>,
    parent_id: Option<Option<String>>,
    space_id: Option<String>,
    pos: Option<f64>,
    labels: Option<Vec<String>>,
    view: Option<String>,
    width: Option<String>,
    cover: Option<String>,
    /// A database's saved views, stored as the client sends them.
    db_views: Option<Value>,
}

pub async fn update_meta(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(u): Json<PageUpdate>) -> R<PageMeta> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    if let Some(t) = &u.title {
        conn.execute("UPDATE pages SET title=?2 WHERE id=?1", params![id, t.trim()])?;
        realtime::publish(&st, &id, WsMsg::Title { from: String::new(), title: t.trim().to_string() });
    }
    if let Some(i) = &u.icon {
        conn.execute("UPDATE pages SET icon=?2 WHERE id=?1", params![id, i])?;
    }
    if let Some(sp) = &u.space_id {
        let role = space_role(&conn, &a.user, sp).ok_or_else(|| forbidden("No access to target space"))?;
        if role_rank(&role) < 3 {
            return Err(forbidden("Edit permission required in target space"));
        }
        move_subtree(&conn, &id, sp)?;
        conn.execute("UPDATE pages SET parent_id=NULL WHERE id=?1", [&id])?;
    }
    if let Some(parent) = &u.parent_id {
        if let Some(p) = parent {
            if ancestors(&conn, p).contains(&id) {
                return Err(bad("A page cannot be moved under itself"));
            }
            require_edit(&conn, &a.user, p)?;
            let psp: String = conn.query_row("SELECT space_id FROM pages WHERE id=?1", [p], |r| r.get(0))?;
            move_subtree(&conn, &id, &psp)?;
        }
        conn.execute("UPDATE pages SET parent_id=?2 WHERE id=?1", params![id, parent])?;
    }
    if let Some(pos) = u.pos {
        conn.execute("UPDATE pages SET pos=?2 WHERE id=?1", params![id, pos])?;
    }
    if let Some(v) = &u.view {
        conn.execute("UPDATE pages SET props=json_set(props,'$.view',?2) WHERE id=?1", params![id, v])?;
    }
    if let Some(v) = &u.db_views {
        let s = v.to_string();
        if !v.is_array() || s.len() > 64 * 1024 {
            return Err(bad("Views must be a list, at most 64 KB"));
        }
        conn.execute("UPDATE pages SET props=json_set(props,'$.db_views',json(?2)) WHERE id=?1", params![id, s])?;
    }
    if let Some(w) = &u.width {
        if !["narrow", "normal", "full"].contains(&w.as_str()) {
            return Err(bad("Width must be narrow, normal or full"));
        }
        conn.execute("UPDATE pages SET props=json_set(props,'$.width',?2) WHERE id=?1", params![id, w])?;
    }
    if let Some(c) = &u.cover {
        // a gradient preset ("g:name") or an uploaded image's media id
        let ok = c.is_empty()
            || (c.starts_with("g:") && c.len() < 32)
            || conn.query_row("SELECT 1 FROM media WHERE id=?1", [c], |_| Ok(())).is_ok();
        if !ok {
            return Err(bad("Unknown cover image"));
        }
        conn.execute("UPDATE pages SET props=json_set(props,'$.cover',?2) WHERE id=?1", params![id, c])?;
    }
    if let Some(labels) = &u.labels {
        let old = page_labels(&conn, &id);
        conn.execute("DELETE FROM labels WHERE page_id=?1", [&id])?;
        for l in labels {
            let l = l.trim().to_lowercase().replace(' ', "-");
            if !l.is_empty() {
                conn.execute("INSERT OR IGNORE INTO labels(page_id,label) VALUES(?1,?2)", params![id, l])?;
                if !old.contains(&l) {
                    automation::fire(&st, &conn, "label_added", &id, &a.user.id, &l);
                }
            }
        }
    }
    touch_page(&conn, &id, &a.user.id);
    search::reindex(&conn, &id);
    Ok(Json(load_page(&conn, &id)?))
}

/// Where a dragged page lands, relative to `target`.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum MovePosition {
    /// Sibling directly above `target`.
    Before,
    /// Sibling directly below `target`.
    After,
    /// Last child of `target` (or of the space root when there is no target).
    Inside,
    /// First child of `target` (or of the space root when there is no target).
    InsideStart,
}

#[derive(Deserialize)]
pub struct MoveReq {
    /// Page the drop is relative to. `None` means the root of `space_id`.
    target: Option<String>,
    space_id: Option<String>,
    position: MovePosition,
}

/// Sibling order position for a page inserted at `idx` among siblings whose
/// positions are `sib` (sorted ascending). `None` when there is no room left
/// between the neighbours and the siblings need renumbering.
pub fn slot_pos(sib: &[f64], idx: usize) -> Option<f64> {
    let prev = idx.checked_sub(1).and_then(|i| sib.get(i)).copied();
    let next = sib.get(idx).copied();
    match (prev, next) {
        (None, None) => Some(1024.0),
        (Some(p), None) => Some(p + 1024.0),
        (None, Some(n)) => Some(n - 1024.0),
        (Some(p), Some(n)) => {
            let mid = (p + n) / 2.0;
            (mid > p && mid < n && n - p > 1e-6).then_some(mid)
        }
    }
}

/// Moves `id` under `parent` (in `space`), slotting it into the sibling order.
/// Permission checks are the caller's job.
pub fn move_page_tx(
    conn: &Connection,
    id: &str,
    space: &str,
    parent: Option<&str>,
    target: Option<&str>,
    position: MovePosition,
) -> Result<(), AppError> {
    let cur_space: String = conn.query_row("SELECT space_id FROM pages WHERE id=?1", [id], |r| r.get(0))?;
    if cur_space != space {
        move_subtree(conn, id, space)?;
    }
    let sib: Vec<(String, f64)> = conn
        .prepare("SELECT id, pos FROM pages WHERE space_id=?1 AND parent_id IS ?2 AND id<>?3 ORDER BY pos, created_at")?
        .query_map(params![space, parent, id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .filter_map(|x| x.ok())
        .collect();
    let at = |t: &str| sib.iter().position(|(s, _)| s == t);
    let idx = match (position, target) {
        (MovePosition::Before, Some(t)) => at(t).ok_or_else(|| bad("Drop target not found"))?,
        (MovePosition::After, Some(t)) => at(t).ok_or_else(|| bad("Drop target not found"))? + 1,
        (MovePosition::InsideStart, _) => 0,
        _ => sib.len(),
    };
    let positions: Vec<f64> = sib.iter().map(|(_, p)| *p).collect();
    let pos = match slot_pos(&positions, idx) {
        Some(p) => p,
        None => {
            // no gap left (or siblings share a position): renumber the whole level
            for (i, (sid, _)) in sib.iter().enumerate() {
                let slot = if i < idx { i } else { i + 1 };
                conn.execute("UPDATE pages SET pos=?2 WHERE id=?1", params![sid, (slot as f64 + 1.0) * 1024.0])?;
            }
            (idx as f64 + 1.0) * 1024.0
        }
    };
    conn.execute("UPDATE pages SET parent_id=?2, pos=?3 WHERE id=?1", params![id, parent, pos])?;
    Ok(())
}

/// Drag-and-drop move from the sidebar: re-parent and reorder in one call.
pub async fn move_page(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(m): Json<MoveReq>) -> R<PageMeta> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let (space, parent): (String, Option<String>) = match (&m.target, m.position) {
        (Some(t), MovePosition::Before | MovePosition::After) => {
            if *t == id {
                return Err(bad("A page cannot be moved next to itself"));
            }
            conn.query_row("SELECT space_id, parent_id FROM pages WHERE id=?1", [t], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
                .ok_or_else(|| bad("Drop target not found"))?
        }
        (Some(t), _) => {
            let sp: String = conn
                .query_row("SELECT space_id FROM pages WHERE id=?1", [t], |r| r.get(0))
                .optional()?
                .ok_or_else(|| bad("Drop target not found"))?;
            (sp, Some(t.clone()))
        }
        (None, _) => (m.space_id.clone().ok_or_else(|| bad("space_id or target is required"))?, None),
    };
    if let Some(p) = &parent {
        if ancestors(&conn, p).contains(&id) {
            return Err(bad("A page cannot be moved under itself"));
        }
        require_edit(&conn, &a.user, p)?;
    }
    let cur_space: String = conn.query_row("SELECT space_id FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
    if parent.is_none() || cur_space != space {
        let role = space_role(&conn, &a.user, &space).ok_or_else(|| forbidden("No access to target space"))?;
        if role_rank(&role) < 3 {
            return Err(forbidden("Edit permission required in target space"));
        }
    }
    let tx = conn.unchecked_transaction()?;
    move_page_tx(&tx, &id, &space, parent.as_deref(), m.target.as_deref(), m.position)?;
    tx.commit()?;
    search::reindex(&conn, &id);
    Ok(Json(load_page(&conn, &id)?))
}

fn move_subtree(conn: &Connection, root: &str, space: &str) -> rusqlite::Result<()> {
    let mut stack = vec![root.to_string()];
    while let Some(id) = stack.pop() {
        conn.execute("UPDATE pages SET space_id=?2 WHERE id=?1", params![id, space])?;
        let mut stmt = conn.prepare("SELECT id FROM pages WHERE parent_id=?1")?;
        stack.extend(stmt.query_map([&id], |r| r.get::<_, String>(0))?.filter_map(|x| x.ok()));
    }
    Ok(())
}

fn descendants(conn: &Connection, root: &str) -> Vec<String> {
    let mut out = vec![];
    let mut stack = vec![root.to_string()];
    while let Some(id) = stack.pop() {
        if let Ok(mut stmt) = conn.prepare("SELECT id FROM pages WHERE parent_id=?1") {
            if let Ok(it) = stmt.query_map([&id], |r| r.get::<_, String>(0)) {
                stack.extend(it.filter_map(|x| x.ok()));
            }
        }
        out.push(id);
    }
    out
}

pub async fn delete_page(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    let acc = page_access(&conn, &a.user, &id)?;
    if !acc.admin {
        return Err(forbidden("Only space admins can permanently delete pages"));
    }
    let title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
    for d in descendants(&conn, &id) {
        conn.execute("DELETE FROM pages WHERE id=?1", [&d])?;
        conn.execute("DELETE FROM search_idx WHERE page_id=?1", [&d])?;
    }
    audit(&conn, &a.user.id, "page.delete", &id, &title, &a.ip);
    ok()
}

/// Apply one block upsert with last-writer-wins semantics. Returns the winning block.
pub fn apply_block(conn: &Connection, page_id: &str, mut b: Block, user_id: &str) -> rusqlite::Result<Block> {
    let existing: Option<(i64, String)> = conn
        .query_row("SELECT ts, page_id FROM blocks WHERE id=?1", [&b.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let now = db::now();
    b.page_id = page_id.to_string();
    b.text = sanitize_inline(&b.text);
    b.updated_by = user_id.to_string();
    match existing {
        Some((_, pid)) if pid != page_id => return Err(rusqlite::Error::QueryReturnedNoRows),
        Some((ts, _)) if b.ts != 0 && b.ts < ts => {
            // stale write: keep the newer state
            return conn.query_row(&format!("SELECT {BLOCK_COLS} FROM blocks WHERE id=?1"), [&b.id], block_row);
        }
        Some((ts, _)) => {
            b.ts = now.max(ts + 1);
            conn.execute(
                "UPDATE blocks SET pos=?2, kind=?3, text=?4, props=?5, ts=?6, updated_by=?7, deleted=0 WHERE id=?1",
                params![b.id, b.pos, b.kind, b.text, b.props.to_string(), b.ts, user_id],
            )?;
        }
        None => {
            b.ts = now;
            if b.id.is_empty() {
                b.id = db::uid();
            }
            conn.execute(
                "INSERT INTO blocks(id,page_id,pos,kind,text,props,ts,updated_by) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![b.id, page_id, b.pos, b.kind, b.text, b.props.to_string(), b.ts, user_id],
            )?;
        }
    }
    Ok(b)
}

#[derive(Deserialize)]
pub struct BlockOps {
    #[serde(default)]
    upserts: Vec<Block>,
    #[serde(default)]
    deletes: Vec<String>,
    #[serde(default)]
    replace_all: bool,
}

pub async fn upsert_blocks(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(ops): Json<BlockOps>) -> R<Vec<Block>> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    if ops.replace_all {
        conn.execute("UPDATE blocks SET deleted=1, ts=?2 WHERE page_id=?1", params![id, db::now()])?;
    }
    let mut out = vec![];
    for b in ops.upserts {
        let b = apply_block(&conn, &id, b, &a.user.id)?;
        realtime::publish(&st, &id, WsMsg::Block { from: String::new(), block: b.clone() });
        out.push(b);
    }
    for d in ops.deletes {
        conn.execute("UPDATE blocks SET deleted=1, ts=?3 WHERE id=?1 AND page_id=?2", params![d, id, db::now()])?;
        realtime::publish(&st, &id, WsMsg::BlockDel { from: String::new(), id: d });
    }
    if ops.replace_all {
        realtime::publish(&st, &id, WsMsg::Reload { from: String::new() });
    }
    touch_page(&conn, &id, &a.user.id);
    search::reindex(&conn, &id);
    automation::fire(&st, &conn, "page_updated", &id, &a.user.id, "");
    Ok(Json(out))
}

pub async fn archive(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let n = archive_tree(&conn, &id, true)?;
    audit(&conn, &a.user.id, "page.archive", &id, &format!("{n} pages"), &a.ip);
    Ok(Json(json!({"archived": n})))
}

pub fn archive_tree(conn: &Connection, id: &str, archived: bool) -> rusqlite::Result<usize> {
    let ids = descendants(conn, id);
    let now = db::now();
    for d in &ids {
        conn.execute(
            "UPDATE pages SET archived=?2, archived_at=?3 WHERE id=?1",
            params![d, archived as i64, if archived { now } else { 0 }],
        )?;
    }
    Ok(ids.len())
}

pub async fn unarchive(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    let acc = page_access(&conn, &a.user, &id)?;
    if !acc.edit {
        return Err(forbidden("Edit permission required"));
    }
    let n = archive_tree(&conn, &id, false)?;
    audit(&conn, &a.user.id, "page.restore", &id, &format!("{n} pages"), &a.ip);
    Ok(Json(json!({"restored": n})))
}

pub async fn convert(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<PageMeta> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let p = load_page(&conn, &id)?;
    let (kind, note) = match p.kind.as_str() {
        "live" => ("page", "Converted from live doc"),
        "page" => ("live", "Converted to live doc"),
        _ => return Err(bad("Only pages and live docs can be converted")),
    };
    conn.execute("UPDATE pages SET kind=?2 WHERE id=?1", params![id, kind])?;
    if kind == "page" {
        // promote: capture the live content as the first governed version
        snapshot(&conn, &id, &a.user.id, note)?;
    }
    audit(&conn, &a.user.id, "page.convert", &id, kind, &a.ip);
    realtime::publish(&st, &id, WsMsg::Reload { from: String::new() });
    Ok(Json(load_page(&conn, &id)?))
}

pub fn snapshot(conn: &Connection, id: &str, user: &str, message: &str) -> Result<i64, AppError> {
    let blocks = load_blocks(conn, id);
    let title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [id], |r| r.get(0))?;
    let version: i64 = conn.query_row("SELECT version FROM pages WHERE id=?1", [id], |r| r.get::<_, i64>(0))? + 1;
    let now = db::now();
    conn.execute(
        "INSERT INTO page_versions(id,page_id,version,title,snapshot,message,created_by,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![db::uid(), id, version, title, serde_json::to_string(&blocks)?, message, user, now],
    )?;
    conn.execute(
        "UPDATE pages SET version=?2, status='published', published_at=?3 WHERE id=?1",
        params![id, version, now],
    )?;
    Ok(version)
}

#[derive(Deserialize, Default)]
pub struct PublishReq {
    #[serde(default)]
    message: String,
    #[serde(default)]
    notify_watchers: bool,
}

pub async fn publish(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(r): Json<PublishReq>) -> R<PageMeta> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let v = snapshot(&conn, &id, &a.user.id, &r.message)?;
    touch_page(&conn, &id, &a.user.id);
    if r.notify_watchers {
        let title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
        for w in watchers(&conn, &id).into_iter().filter(|w| *w != a.user.id) {
            notify(&conn, &w, "publish", &format!("{} published v{v} of {title}", a.user.name), &r.message, &format!("#/page/{id}"));
        }
    }
    automation::fire(&st, &conn, "page_published", &id, &a.user.id, "");
    realtime::publish(&st, &id, WsMsg::Reload { from: String::new() });
    Ok(Json(load_page(&conn, &id)?))
}

/// Follow or unfollow a page: watchers are notified when it's published or commented on.
pub async fn watch(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let n = conn.execute("DELETE FROM watches WHERE page_id=?1 AND user_id=?2", params![id, a.user.id])?;
    if n == 0 {
        conn.execute("INSERT INTO watches(page_id,user_id) VALUES(?1,?2)", params![id, a.user.id])?;
    }
    Ok(Json(json!({ "watching": n == 0 })))
}

#[derive(Deserialize)]
pub struct AccessAsk {
    #[serde(default)]
    message: String,
}

/// Ask for access to a page you can't open. The page's author, the people who manage its
/// restrictions and the space's admins are told; the request waits in the Share dialog.
pub async fn request_access(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(r): Json<AccessAsk>) -> R<Value> {
    let conn = st.db();
    let acc = page_access(&conn, &a.user, &id)?;
    if acc.view {
        return Err(bad("You already have access to this page"));
    }
    let pending = conn
        .query_row("SELECT 1 FROM access_requests WHERE page_id=?1 AND user_id=?2 AND status='pending'", params![id, a.user.id], |_| Ok(()))
        .is_ok();
    if !pending {
        let message: String = r.message.trim().chars().take(500).collect();
        conn.execute(
            "INSERT INTO access_requests(id,page_id,user_id,message,created_at) VALUES(?1,?2,?3,?4,?5)",
            params![db::uid(), id, a.user.id, message, db::now()],
        )?;
        let (title, author, space): (String, String, String) =
            conn.query_row("SELECT title, created_by, space_id FROM pages WHERE id=?1", [&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let mut deciders = vec![author];
        for pid in ancestors(&conn, &id) {
            let mut s = conn.prepare("SELECT user_id FROM page_restrictions WHERE page_id=?1 AND can_edit=1")?;
            deciders.extend(s.query_map([&pid], |r| r.get::<_, String>(0))?.flatten());
        }
        let mut s = conn.prepare("SELECT user_id FROM space_members WHERE space_id=?1 AND role='admin'")?;
        deciders.extend(s.query_map([&space], |r| r.get::<_, String>(0))?.flatten());
        deciders.sort();
        deciders.dedup();
        for d in deciders.into_iter().filter(|d| *d != a.user.id) {
            notify(&conn, &d, "access", &format!("{} asked for access to “{title}”", a.user.name), &message, &format!("#/page/{id}?share=requests"));
        }
        audit(&conn, &a.user.id, "access.request", &id, &message, &a.ip);
    }
    Ok(Json(json!({ "requested": true })))
}

pub async fn access_requests(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<AccessRequest>> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let mut s = conn.prepare(
        "SELECT r.id, r.page_id, r.user_id, u.name, u.email, r.message, r.created_at FROM access_requests r JOIN users u ON u.id=r.user_id
         WHERE r.page_id=?1 AND r.status='pending' ORDER BY r.created_at",
    )?;
    let rows = s
        .query_map([&id], |r| {
            Ok(AccessRequest { id: r.get(0)?, page_id: r.get(1)?, user_id: r.get(2)?, user_name: r.get(3)?, user_email: r.get(4)?, message: r.get(5)?, created_at: r.get(6)? })
        })?
        .flatten()
        .collect();
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct AccessDecision {
    /// "view" | "edit" | "decline"
    decision: String,
}

/// Grant (view or edit) or decline a request. Granting adds the person wherever they were
/// kept out: to each restricted page above this one, and to the space if they had no role.
pub async fn decide_access(State(st): State<S>, a: Auth, Path((id, rid)): Path<(String, String)>, Json(d): Json<AccessDecision>) -> R<Value> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let uid: String = conn.query_row("SELECT user_id FROM access_requests WHERE id=?1 AND page_id=?2 AND status='pending'", params![rid, id], |r| r.get(0))?;
    let title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
    if d.decision == "decline" {
        conn.execute("UPDATE access_requests SET status='declined' WHERE id=?1", [&rid])?;
        notify(&conn, &uid, "access", &format!("Your request for “{title}” was declined"), "", "#/");
        audit(&conn, &a.user.id, "access.decline", &id, &uid, &a.ip);
        return ok();
    }
    let edit = d.decision == "edit";
    let user = load_user(&conn, &uid)?;
    let space: String = conn.query_row("SELECT space_id FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
    if space_role(&conn, &user, &space).is_none() {
        conn.execute(
            "INSERT INTO space_members(space_id,user_id,role) VALUES(?1,?2,?3) ON CONFLICT(space_id,user_id) DO NOTHING",
            params![space, uid, if edit { "editor" } else { "viewer" }],
        )?;
    }
    for pid in ancestors(&conn, &id) {
        let restricted = conn.query_row("SELECT 1 FROM page_restrictions WHERE page_id=?1 LIMIT 1", [&pid], |_| Ok(())).is_ok();
        if restricted {
            conn.execute(
                "INSERT INTO page_restrictions(page_id,user_id,can_edit) VALUES(?1,?2,?3) ON CONFLICT(page_id,user_id) DO UPDATE SET can_edit=MAX(can_edit, excluded.can_edit)",
                params![pid, uid, edit as i64],
            )?;
        }
    }
    conn.execute("UPDATE access_requests SET status='granted' WHERE id=?1", [&rid])?;
    notify(&conn, &uid, "access", &format!("{} gave you access to “{title}”", a.user.name), if edit { "You can edit it." } else { "You can view it." }, &format!("#/page/{id}"));
    audit(&conn, &a.user.id, "access.grant", &id, &format!("{uid} {}", if edit { "edit" } else { "view" }), &a.ip);
    ok()
}

pub async fn star(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let removed = conn.execute("DELETE FROM stars WHERE user_id=?1 AND page_id=?2", params![a.user.id, id])?;
    if removed == 0 {
        conn.execute("INSERT INTO stars(user_id,page_id,at) VALUES(?1,?2,?3)", params![a.user.id, id, db::now()])?;
    }
    Ok(Json(json!({"starred": removed == 0})))
}

pub async fn record_view(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    conn.execute("INSERT INTO views(page_id,user_id,at) VALUES(?1,?2,?3)", params![id, a.user.id, db::now()])?;
    ok()
}

pub fn page_stats(conn: &Connection, id: &str) -> rusqlite::Result<PageStats> {
    let since = db::now() - 30 * 86_400_000;
    let views: i64 = conn.query_row("SELECT COUNT(*) FROM views WHERE page_id=?1", [id], |r| r.get(0))?;
    let unique_viewers: i64 = conn.query_row("SELECT COUNT(DISTINCT user_id) FROM views WHERE page_id=?1", [id], |r| r.get(0))?;
    let comments: i64 = conn.query_row("SELECT COUNT(*) FROM comments WHERE page_id=?1", [id], |r| r.get(0))?;
    let reactions: i64 = conn.query_row(
        "SELECT COUNT(*) FROM reactions r JOIN comments c ON c.id=r.comment_id WHERE c.page_id=?1",
        [id],
        |r| r.get(0),
    )?;
    let versions: i64 = conn.query_row("SELECT COUNT(*) FROM page_versions WHERE page_id=?1", [id], |r| r.get(0))?;
    let mut stmt = conn.prepare(
        "SELECT date(at/1000,'unixepoch') d, COUNT(*) FROM views WHERE page_id=?1 AND at>?2 GROUP BY d ORDER BY d",
    )?;
    let daily: Vec<(String, i64)> = stmt.query_map(params![id, since], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(|x| x.ok()).collect();
    let daily = crate::api_home::fill_days(conn, daily, 30);
    let mut stmt = conn.prepare(
        "SELECT u.name, COUNT(*) c FROM views v JOIN users u ON u.id=v.user_id WHERE v.page_id=?1 GROUP BY v.user_id ORDER BY c DESC LIMIT 10",
    )?;
    let viewers = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(|x| x.ok()).collect();
    Ok(PageStats { views, unique_viewers, comments, reactions, versions, daily, viewers })
}

pub async fn stats(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<PageStats> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    Ok(Json(page_stats(&conn, &id)?))
}

pub async fn versions(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<Version>> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let mut stmt = conn.prepare(
        "SELECT v.id, v.page_id, v.version, v.title, v.message, v.created_by, COALESCE(u.name,'Someone'), v.created_at
         FROM page_versions v LEFT JOIN users u ON u.id=v.created_by WHERE v.page_id=?1 ORDER BY v.version DESC",
    )?;
    let rows = stmt
        .query_map([&id], |r| {
            Ok(Version {
                id: r.get(0)?,
                page_id: r.get(1)?,
                version: r.get(2)?,
                title: r.get(3)?,
                message: r.get(4)?,
                created_by: r.get(5)?,
                created_by_name: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(rows))
}

fn version_snapshot(conn: &Connection, id: &str, v: i64) -> Result<(String, Vec<Block>), AppError> {
    if v <= 0 {
        let title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [id], |r| r.get(0))?;
        return Ok((title, load_blocks(conn, id)));
    }
    let (title, snap): (String, String) = conn.query_row(
        "SELECT title, snapshot FROM page_versions WHERE page_id=?1 AND version=?2",
        params![id, v],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((title, serde_json::from_str(&snap)?))
}

pub async fn version_blocks(State(st): State<S>, a: Auth, Path((id, v)): Path<(String, i64)>) -> R<Vec<Block>> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    Ok(Json(version_snapshot(&conn, &id, v)?.1))
}

pub async fn restore_version(State(st): State<S>, a: Auth, Path((id, v)): Path<(String, i64)>) -> R<PageMeta> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let (title, blocks) = version_snapshot(&conn, &id, v)?;
    let now = db::now();
    conn.execute("UPDATE blocks SET deleted=1, ts=?2 WHERE page_id=?1", params![id, now])?;
    for b in blocks {
        conn.execute(
            "INSERT INTO blocks(id,page_id,pos,kind,text,props,ts,updated_by,deleted) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0)
             ON CONFLICT(id) DO UPDATE SET pos=excluded.pos, kind=excluded.kind, text=excluded.text, props=excluded.props, ts=excluded.ts, updated_by=excluded.updated_by, deleted=0",
            params![b.id, id, b.pos, b.kind, b.text, b.props.to_string(), now + 1, a.user.id],
        )?;
    }
    conn.execute("UPDATE pages SET title=?2 WHERE id=?1", params![id, title])?;
    snapshot(&conn, &id, &a.user.id, &format!("Restored from v{v}"))?;
    touch_page(&conn, &id, &a.user.id);
    search::reindex(&conn, &id);
    audit(&conn, &a.user.id, "page.restore_version", &id, &format!("v{v}"), &a.ip);
    realtime::publish(&st, &id, WsMsg::Reload { from: String::new() });
    Ok(Json(load_page(&conn, &id)?))
}

#[derive(Deserialize)]
pub struct DiffQ {
    from: i64,
    to: i64,
}

fn word_diff(a: &str, b: &str) -> (Vec<DiffSeg>, Vec<DiffSeg>) {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_words(a, b);
    let (mut l, mut r) = (vec![], vec![]);
    for c in diff.iter_all_changes() {
        let seg = |op: &str| DiffSeg { op: op.into(), text: c.value().to_string() };
        match c.tag() {
            ChangeTag::Equal => {
                l.push(seg("same"));
                r.push(seg("same"));
            }
            ChangeTag::Delete => l.push(seg("del")),
            ChangeTag::Insert => r.push(seg("add")),
        }
    }
    (l, r)
}

fn block_plain(b: &Block) -> String {
    let t = codex_core::text::strip_html(&b.text);
    match b.kind.as_str() {
        "todo" => format!("{} {t}", if b.props["checked"].as_bool().unwrap_or(false) { "☑" } else { "☐" }),
        "divider" => "———".into(),
        "macro" | "video" | "image" | "embed" | "chart" | "flow" => format!("[{}] {t}", b.kind),
        _ => t,
    }
}

pub fn diff_blocks(old: &[Block], new: &[Block]) -> (Vec<DiffRow>, usize, usize, usize) {
    use similar::{capture_diff_slices, Algorithm, DiffOp};
    let oi: Vec<&str> = old.iter().map(|b| b.id.as_str()).collect();
    let ni: Vec<&str> = new.iter().map(|b| b.id.as_str()).collect();
    let mut rows = vec![];
    let (mut added, mut removed, mut changed) = (0, 0, 0);
    let one = |t: String, op: &str| vec![DiffSeg { op: op.into(), text: t }];
    for op in capture_diff_slices(Algorithm::Myers, &oi, &ni) {
        match op {
            DiffOp::Equal { old_index, new_index, len } => {
                for k in 0..len {
                    let (a, b) = (&old[old_index + k], &new[new_index + k]);
                    let (pa, pb) = (block_plain(a), block_plain(b));
                    if pa == pb && a.kind == b.kind {
                        rows.push(DiffRow { op: "same".into(), kind: b.kind.clone(), left: one(pa.clone(), "same"), right: one(pb, "same") });
                    } else {
                        changed += 1;
                        let (l, r) = word_diff(&pa, &pb);
                        rows.push(DiffRow { op: "mod".into(), kind: b.kind.clone(), left: l, right: r });
                    }
                }
            }
            DiffOp::Delete { old_index, old_len, .. } => {
                for b in &old[old_index..old_index + old_len] {
                    removed += 1;
                    rows.push(DiffRow { op: "del".into(), kind: b.kind.clone(), left: one(block_plain(b), "del"), right: vec![] });
                }
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                for b in &new[new_index..new_index + new_len] {
                    added += 1;
                    rows.push(DiffRow { op: "add".into(), kind: b.kind.clone(), left: vec![], right: one(block_plain(b), "add") });
                }
            }
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                for b in &old[old_index..old_index + old_len] {
                    removed += 1;
                    rows.push(DiffRow { op: "del".into(), kind: b.kind.clone(), left: one(block_plain(b), "del"), right: vec![] });
                }
                for b in &new[new_index..new_index + new_len] {
                    added += 1;
                    rows.push(DiffRow { op: "add".into(), kind: b.kind.clone(), left: vec![], right: one(block_plain(b), "add") });
                }
            }
        }
    }
    (rows, added, removed, changed)
}

pub async fn diff(State(st): State<S>, a: Auth, Path(id): Path<String>, Query(q): Query<DiffQ>) -> R<DiffResult> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let (title_from, old) = version_snapshot(&conn, &id, q.from)?;
    let (title_to, new) = version_snapshot(&conn, &id, q.to)?;
    let (rows, added, removed, changed) = diff_blocks(&old, &new);
    Ok(Json(DiffResult { from: q.from, to: q.to, title_from, title_to, rows, added, removed, changed }))
}

pub async fn restrictions(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<Restriction>> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let mut stmt = conn.prepare(
        "SELECT r.user_id, COALESCE(u.name,'?'), r.can_edit FROM page_restrictions r LEFT JOIN users u ON u.id=r.user_id WHERE r.page_id=?1",
    )?;
    let rows = stmt
        .query_map([&id], |r| Ok(Restriction { user_id: r.get(0)?, name: r.get(1)?, can_edit: r.get::<_, i64>(2)? != 0 }))?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(rows))
}

pub async fn set_restrictions(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(list): Json<Vec<Restriction>>) -> R<Vec<Restriction>> {
    {
        let conn = st.db();
        require_edit(&conn, &a.user, &id)?;
        conn.execute("DELETE FROM page_restrictions WHERE page_id=?1", [&id])?;
        let mut list = list;
        // never lock out the person setting restrictions
        if !list.is_empty() && !list.iter().any(|r| r.user_id == a.user.id) {
            list.push(Restriction { user_id: a.user.id.clone(), name: a.user.name.clone(), can_edit: true });
        }
        for r in &list {
            conn.execute(
                "INSERT INTO page_restrictions(page_id,user_id,can_edit) VALUES(?1,?2,?3)",
                params![id, r.user_id, r.can_edit as i64],
            )?;
        }
        audit(&conn, &a.user.id, "page.restrict", &id, &format!("{} users", list.len()), &a.ip);
    }
    restrictions(State(st), a, Path(id)).await
}

#[derive(Deserialize)]
pub struct NewShare {
    days: Option<i64>,
    include_children: Option<bool>,
}

pub async fn shares(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<ShareLink>> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let mut stmt = conn.prepare(
        "SELECT s.token,s.page_id,s.created_at,s.expires_at,s.include_children,s.views,COALESCE(u.name,'') FROM share_links s
         LEFT JOIN users u ON u.id=s.created_by WHERE s.page_id=?1 ORDER BY s.created_at DESC",
    )?;
    let rows = stmt
        .query_map([&id], |r| {
            Ok(ShareLink {
                token: r.get(0)?,
                page_id: r.get(1)?,
                created_at: r.get(2)?,
                expires_at: r.get(3)?,
                include_children: r.get::<_, i64>(4)? != 0,
                views: r.get(5)?,
                created_by: r.get(6)?,
            })
        })?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(rows))
}

pub async fn create_share(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(n): Json<NewShare>) -> R<ShareLink> {
    let s = st.settings();
    if !s.public_links_enabled {
        return Err(forbidden("Public links are disabled by your administrator"));
    }
    if a.user.role == "guest" {
        return Err(forbidden("Guests cannot create public links"));
    }
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let max = s.public_link_max_days.max(1);
    let days = n.days.unwrap_or(max).clamp(1, max);
    let now = db::now();
    let link = ShareLink {
        token: db::token()[..24].to_string(),
        page_id: id.clone(),
        created_at: now,
        expires_at: now + days * 86_400_000,
        include_children: n.include_children.unwrap_or(false),
        views: 0,
        created_by: a.user.name.clone(),
    };
    conn.execute(
        "INSERT INTO share_links(token,page_id,created_by,created_at,expires_at,include_children) VALUES(?1,?2,?3,?4,?5,?6)",
        params![link.token, id, a.user.id, now, link.expires_at, link.include_children as i64],
    )?;
    audit(&conn, &a.user.id, "share.create", &id, &format!("{days} days"), &a.ip);
    Ok(Json(link))
}

pub async fn delete_share(State(st): State<S>, a: Auth, Path(token): Path<String>) -> R<Value> {
    let conn = st.db();
    let pid: String = conn.query_row("SELECT page_id FROM share_links WHERE token=?1", [&token], |r| r.get(0))?;
    require_edit(&conn, &a.user, &pid)?;
    conn.execute("DELETE FROM share_links WHERE token=?1", [&token])?;
    audit(&conn, &a.user.id, "share.revoke", &pid, "", &a.ip);
    ok()
}

#[derive(Deserialize)]
pub struct PublicQ {
    page: Option<String>,
}

/// Anonymous read-only view of a shared page (no account needed).
pub async fn public_page(State(st): State<S>, Path(token): Path<String>, Query(q): Query<PublicQ>) -> R<Value> {
    if !st.settings().public_links_enabled {
        return Err(forbidden("Public links are disabled"));
    }
    let conn = st.db();
    let (root, expires, children): (String, i64, bool) = conn.query_row(
        "SELECT page_id, expires_at, include_children FROM share_links WHERE token=?1",
        [&token],
        |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)),
    )?;
    if expires > 0 && expires < db::now() {
        return Err(forbidden("This link has expired"));
    }
    let id = match q.page {
        Some(p) if children && ancestors(&conn, &p).contains(&root) && !restricted_below(&conn, &p, &root) => p,
        Some(_) => return Err(forbidden("Not part of this share")),
        None => root.clone(),
    };
    let meta = load_page(&conn, &id)?;
    if meta.archived {
        return Err(not_found());
    }
    conn.execute("UPDATE share_links SET views=views+1 WHERE token=?1", [&token])?;
    let blocks = if meta.kind == "page" && meta.version > 0 { latest_snapshot(&conn, &id).unwrap_or_default() } else { load_blocks(&conn, &id) };
    let kids: Vec<PageMeta> = if children {
        conn.prepare(&format!("SELECT {PAGE_COLS} FROM pages WHERE parent_id=?1 AND archived=0 ORDER BY pos"))?
            .query_map([&id], page_row)?
            .filter_map(|x| x.ok())
            .filter(|p| !restricted_below(&conn, &p.id, &root))
            .collect()
    } else {
        vec![]
    };
    let elements = if meta.kind == "whiteboard" { load_elements(&conn, &id) } else { vec![] };
    let dbdata = if meta.kind == "database" { Some(api_db::load_db(&conn, &id, false)?) } else { None };
    let org = st.settings().org_name;
    Ok(Json(json!({ "meta": meta, "blocks": blocks, "children": kids, "elements": elements, "db": dbdata, "org": org, "root": root })))
}

/// Whether `page`, or any page between it and the shared `root`, has its own restrictions.
/// A public link shares the root as its creator chose; a page under it that someone later
/// restricted must stay private.
fn restricted_below(conn: &Connection, page: &str, root: &str) -> bool {
    ancestors(conn, page)
        .iter()
        .take_while(|id| id.as_str() != root)
        .any(|id| conn.query_row("SELECT 1 FROM page_restrictions WHERE page_id=?1 LIMIT 1", [id], |_| Ok(())).is_ok())
}

#[derive(Deserialize)]
pub struct ElevateReq {
    justification: String,
}

/// Break-glass: an org admin gains temporary access to a restricted page. Requires a
/// justification, is audit-logged and notifies the page author.
pub async fn elevate(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(r): Json<ElevateReq>) -> R<Value> {
    require_admin(&a)?;
    if r.justification.trim().len() < 15 {
        return Err(bad("Provide a justification of at least 15 characters"));
    }
    let conn = st.db();
    let (title, author): (String, String) =
        conn.query_row("SELECT title, created_by FROM pages WHERE id=?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let now = db::now();
    let expires = now + 60 * 60 * 1000;
    conn.execute(
        "INSERT INTO elevations(id,user_id,page_id,justification,granted_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6)",
        params![db::uid(), a.user.id, id, r.justification.trim(), now, expires],
    )?;
    audit(&conn, &a.user.id, "breakglass.elevate", &id, r.justification.trim(), &a.ip);
    let mut alerted = vec![author.clone()];
    let mut stmt = conn.prepare("SELECT user_id FROM page_restrictions WHERE page_id=?1 AND can_edit=1")?;
    alerted.extend(stmt.query_map([&id], |r| r.get::<_, String>(0))?.filter_map(|x| x.ok()));
    alerted.sort();
    alerted.dedup();
    for u in alerted.iter().filter(|u| **u != a.user.id) {
        notify(
            &conn,
            u,
            "security",
            &format!("⚠️ {} used break-glass access on “{}”", a.user.name, title),
            &format!("Justification: {} (access expires in 60 minutes)", r.justification.trim()),
            &format!("#/page/{id}"),
        );
    }
    Ok(Json(json!({ "expires_at": expires, "notified": alerted.len() })))
}

pub fn load_elements(conn: &Connection, page_id: &str) -> Vec<WbElement> {
    conn.prepare("SELECT id,page_id,kind,x,y,w,h,text,color,props,z,ts FROM wb_elements WHERE page_id=?1 AND deleted=0 ORDER BY z")
        .and_then(|mut s| {
            s.query_map([page_id], |r| {
                Ok(WbElement {
                    id: r.get(0)?,
                    page_id: r.get(1)?,
                    kind: r.get(2)?,
                    x: r.get(3)?,
                    y: r.get(4)?,
                    w: r.get(5)?,
                    h: r.get(6)?,
                    text: r.get(7)?,
                    color: r.get(8)?,
                    props: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or(json!({})),
                    z: r.get(10)?,
                    ts: r.get(11)?,
                })
            })
            .map(|it| it.filter_map(|x| x.ok()).collect())
        })
        .unwrap_or_default()
}

pub fn apply_element(conn: &Connection, page_id: &str, mut el: WbElement) -> rusqlite::Result<WbElement> {
    let existing: Option<i64> = conn.query_row("SELECT ts FROM wb_elements WHERE id=?1", [&el.id], |r| r.get(0)).optional()?;
    let now = db::now();
    el.page_id = page_id.to_string();
    el.ts = now.max(existing.unwrap_or(0) + 1);
    conn.execute(
        "INSERT INTO wb_elements(id,page_id,kind,x,y,w,h,text,color,props,z,ts,deleted) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,0)
         ON CONFLICT(id) DO UPDATE SET kind=excluded.kind,x=excluded.x,y=excluded.y,w=excluded.w,h=excluded.h,text=excluded.text,
         color=excluded.color,props=excluded.props,z=excluded.z,ts=excluded.ts,deleted=0",
        params![el.id, page_id, el.kind, el.x, el.y, el.w, el.h, el.text, el.color, el.props.to_string(), el.z, el.ts],
    )?;
    Ok(el)
}

pub async fn elements(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<WbElement>> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    Ok(Json(load_elements(&conn, &id)))
}

/// Public read API: page content as JSON (structured blocks + plain text).
pub async fn v1_page(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    require_view(&conn, &a.user, &id)?;
    let meta = load_page(&conn, &id)?;
    let blocks = load_blocks(&conn, &id);
    let text = blocks.iter().map(|b| codex_core::text::strip_html(&b.text)).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
    Ok(Json(json!({ "page": meta, "blocks": blocks, "text": text })))
}

#[cfg(test)]
mod move_tests {
    use super::*;

    fn setup() -> Connection {
        let conn = db::open(std::path::Path::new(":memory:")).unwrap();
        conn.execute("INSERT INTO spaces(id,key,name,created_at) VALUES('s1','S1','One',0),('s2','S2','Two',0)", []).unwrap();
        for (id, parent, pos) in [("a", None, 1024.0), ("b", None, 2048.0), ("c", None, 3072.0), ("a1", Some("a"), 1024.0)] {
            conn.execute(
                "INSERT INTO pages(id,space_id,parent_id,title,pos,created_by,created_at,updated_by,updated_at) VALUES(?1,'s1',?2,?1,?3,'u',0,'u',0)",
                params![id, parent, pos],
            )
            .unwrap();
        }
        conn
    }

    fn order(conn: &Connection, space: &str, parent: Option<&str>) -> Vec<String> {
        conn.prepare("SELECT id FROM pages WHERE space_id=?1 AND parent_id IS ?2 ORDER BY pos")
            .unwrap()
            .query_map(params![space, parent], |r| r.get(0))
            .unwrap()
            .map(|x| x.unwrap())
            .collect()
    }

    #[test]
    fn slots() {
        assert_eq!(slot_pos(&[], 0), Some(1024.0));
        assert_eq!(slot_pos(&[1024.0], 1), Some(2048.0));
        assert_eq!(slot_pos(&[1024.0], 0), Some(0.0));
        assert_eq!(slot_pos(&[1024.0, 2048.0], 1), Some(1536.0));
        assert_eq!(slot_pos(&[0.0, 0.0], 1), None);
    }

    #[test]
    fn reorder_siblings() {
        let conn = setup();
        move_page_tx(&conn, "c", "s1", None, Some("a"), MovePosition::Before).unwrap();
        assert_eq!(order(&conn, "s1", None), ["c", "a", "b"]);
        move_page_tx(&conn, "c", "s1", None, Some("b"), MovePosition::After).unwrap();
        assert_eq!(order(&conn, "s1", None), ["a", "b", "c"]);
        move_page_tx(&conn, "a", "s1", None, Some("b"), MovePosition::After).unwrap();
        assert_eq!(order(&conn, "s1", None), ["b", "a", "c"]);
    }

    #[test]
    fn nest_and_unnest() {
        let conn = setup();
        move_page_tx(&conn, "b", "s1", Some("a"), Some("a"), MovePosition::Inside).unwrap();
        assert_eq!(order(&conn, "s1", Some("a")), ["a1", "b"]);
        move_page_tx(&conn, "c", "s1", Some("a"), Some("a"), MovePosition::InsideStart).unwrap();
        assert_eq!(order(&conn, "s1", Some("a")), ["c", "a1", "b"]);
        move_page_tx(&conn, "a1", "s1", None, Some("a"), MovePosition::Before).unwrap();
        assert_eq!(order(&conn, "s1", None), ["a1", "a"]);
    }

    #[test]
    fn renumbers_when_positions_collide() {
        let conn = setup();
        conn.execute("UPDATE pages SET pos=0 WHERE parent_id IS NULL", []).unwrap();
        move_page_tx(&conn, "c", "s1", None, Some("a"), MovePosition::After).unwrap();
        let o = order(&conn, "s1", None);
        assert_eq!(o.len(), 3);
        assert_eq!(o[1], "c");
        assert_eq!(o.iter().position(|x| x == "a"), Some(0));
    }

    #[test]
    fn moves_subtree_across_spaces() {
        let conn = setup();
        move_page_tx(&conn, "a", "s2", None, None, MovePosition::Inside).unwrap();
        assert_eq!(order(&conn, "s2", None), ["a"]);
        let sp: String = conn.query_row("SELECT space_id FROM pages WHERE id='a1'", [], |r| r.get(0)).unwrap();
        assert_eq!(sp, "s2");
    }
}
