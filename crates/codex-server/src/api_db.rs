//! Relational databases: typed properties, rows, bi-directional relations, AI summary
//! properties, sticky-note → task conversion and the public read API.

use crate::{ai, automation, common::*, db, realtime, search, S};
use axum::{
    extract::{Path, State},
    Json,
};
use codex_core::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn prop_row(r: &rusqlite::Row) -> rusqlite::Result<DbProp> {
    Ok(DbProp {
        id: r.get(0)?,
        db_id: r.get(1)?,
        name: r.get(2)?,
        kind: r.get(3)?,
        options: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(json!({})),
        pos: r.get(5)?,
        restricted: r.get::<_, i64>(6)? != 0,
    })
}

pub fn load_props(conn: &Connection, db_id: &str) -> Vec<DbProp> {
    conn.prepare("SELECT id,db_id,name,kind,options,pos,restricted FROM db_props WHERE db_id=?1 ORDER BY pos")
        .and_then(|mut s| s.query_map([db_id], prop_row).map(|it| it.flatten().collect()))
        .unwrap_or_default()
}

fn row_row(r: &rusqlite::Row) -> rusqlite::Result<DbRow> {
    let vals: Value = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(json!({}));
    Ok(DbRow {
        id: r.get(0)?,
        db_id: r.get(1)?,
        values: vals.as_object().cloned().unwrap_or_default(),
        pos: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

pub fn load_rows(conn: &Connection, db_id: &str) -> Vec<DbRow> {
    conn.prepare("SELECT id,db_id,vals,pos,created_at,updated_at FROM db_rows WHERE db_id=?1 ORDER BY pos")
        .and_then(|mut s| s.query_map([db_id], row_row).map(|it| it.flatten().collect()))
        .unwrap_or_default()
}

fn load_row(conn: &Connection, row_id: &str) -> rusqlite::Result<DbRow> {
    conn.query_row("SELECT id,db_id,vals,pos,created_at,updated_at FROM db_rows WHERE id=?1", [row_id], row_row)
}

fn save_row_values(conn: &Connection, row_id: &str, vals: &Map<String, Value>) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE db_rows SET vals=?2, updated_at=?3 WHERE id=?1",
        params![row_id, Value::Object(vals.clone()).to_string(), db::now()],
    )?;
    Ok(())
}

pub fn row_title(conn: &Connection, row: &DbRow) -> String {
    let title_prop: Option<String> =
        conn.query_row("SELECT id FROM db_props WHERE db_id=?1 AND kind='title' LIMIT 1", [&row.db_id], |r| r.get(0)).optional().ok().flatten();
    title_prop
        .and_then(|p| row.values.get(&p).and_then(|v| v.as_str()).map(String::from))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled".into())
}

pub fn load_db(conn: &Connection, db_id: &str, show_restricted: bool) -> Result<DbData, AppError> {
    let mut props = load_props(conn, db_id);
    let mut rows = load_rows(conn, db_id);
    if !show_restricted {
        let hidden: Vec<String> = props.iter().filter(|p| p.restricted).map(|p| p.id.clone()).collect();
        props.retain(|p| !p.restricted);
        for r in rows.iter_mut() {
            for h in &hidden {
                r.values.remove(h);
            }
        }
    }
    let mut titles = HashMap::new();
    for p in props.iter().filter(|p| p.kind == "relation") {
        for r in &rows {
            if let Some(Value::Array(ids)) = r.values.get(&p.id) {
                for id in ids.iter().filter_map(|v| v.as_str()) {
                    if !titles.contains_key(id) {
                        if let Ok(rr) = load_row(conn, id) {
                            titles.insert(id.to_string(), row_title(conn, &rr));
                        }
                    }
                }
            }
        }
    }
    let default_view: String = conn
        .query_row("SELECT COALESCE(json_extract(props,'$.view'),'table') FROM pages WHERE id=?1", [db_id], |r| r.get(0))
        .unwrap_or_else(|_| "table".into());
    let default_group: String = conn
        .query_row("SELECT COALESCE(json_extract(props,'$.group'),'') FROM pages WHERE id=?1", [db_id], |r| r.get(0))
        .unwrap_or_default();
    let views: Value = conn
        .query_row("SELECT json_extract(props,'$.db_views') FROM pages WHERE id=?1", [db_id], |r| r.get::<_, Option<String>>(0))
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    Ok(DbData { props, rows, titles, default_view, default_group, views })
}

fn ensure_db(conn: &Connection, id: &str) -> Result<(), AppError> {
    let kind: String = conn.query_row("SELECT kind FROM pages WHERE id=?1", [id], |r| r.get(0))?;
    if kind != "database" {
        return Err(bad("Not a database"));
    }
    Ok(())
}

fn can_see_restricted(user: &User, acc: &Access) -> bool {
    acc.edit && user.role != "guest"
}

pub async fn list_databases(State(st): State<S>, a: Auth) -> R<Vec<PageMeta>> {
    let conn = st.db();
    Ok(Json(query_pages(&conn, &a.user, "kind='database' AND archived=0 ORDER BY title", &[])))
}

pub async fn get_db(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<DbData> {
    let conn = st.db();
    let acc = require_view(&conn, &a.user, &id)?;
    ensure_db(&conn, &id)?;
    Ok(Json(load_db(&conn, &id, can_see_restricted(&a.user, &acc))?))
}

#[derive(Deserialize)]
pub struct NewProp {
    name: String,
    kind: String,
    #[serde(default)]
    options: Value,
    target: Option<String>,
}

pub async fn add_prop(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(n): Json<NewProp>) -> R<DbProp> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    ensure_db(&conn, &id)?;
    let kinds = ["text", "number", "select", "multi", "checkbox", "date", "person", "url", "relation", "ai_summary"];
    if !kinds.contains(&n.kind.as_str()) {
        return Err(bad("Unknown property type"));
    }
    let max: f64 = conn.query_row("SELECT COALESCE(MAX(pos),0) FROM db_props WHERE db_id=?1", [&id], |r| r.get(0))?;
    let pid = db::uid();
    let mut options = if n.options.is_null() { json!({}) } else { n.options };
    if n.kind == "relation" {
        let target = n.target.ok_or_else(|| bad("Choose a database to relate to"))?;
        require_edit(&conn, &a.user, &target)?;
        ensure_db(&conn, &target)?;
        let rev = db::uid();
        let my_title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
        let tmax: f64 = conn.query_row("SELECT COALESCE(MAX(pos),0) FROM db_props WHERE db_id=?1", [&target], |r| r.get(0))?;
        options = json!({"target": target, "reverse": rev});
        if target == id {
            options = json!({"target": target, "reverse": pid}); // self relation is symmetric
        } else {
            conn.execute(
                "INSERT INTO db_props(id,db_id,name,kind,options,pos) VALUES(?1,?2,?3,'relation',?4,?5)",
                params![rev, target, my_title, json!({"target": id, "reverse": pid}).to_string(), tmax + 1024.0],
            )?;
            realtime::publish(&st, &target, WsMsg::DbChanged { from: String::new() });
        }
    }
    if n.kind == "select" || n.kind == "multi" {
        if options.get("options").is_none() {
            options = json!({"options": []});
        }
    }
    conn.execute(
        "INSERT INTO db_props(id,db_id,name,kind,options,pos) VALUES(?1,?2,?3,?4,?5,?6)",
        params![pid, id, n.name.trim(), n.kind, options.to_string(), max + 1024.0],
    )?;
    if n.kind == "ai_summary" {
        for r in load_rows(&conn, &id) {
            refresh_summaries(&st, &conn, &r.id);
        }
    }
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(load_props(&conn, &id).into_iter().find(|p| p.id == pid).ok_or_else(not_found)?))
}

#[derive(Deserialize)]
pub struct PropUpdate {
    name: Option<String>,
    options: Option<Value>,
    restricted: Option<bool>,
    pos: Option<f64>,
}

pub async fn update_prop(State(st): State<S>, a: Auth, Path((id, pid)): Path<(String, String)>, Json(u): Json<PropUpdate>) -> R<DbProp> {
    let conn = st.db();
    let acc = require_edit(&conn, &a.user, &id)?;
    if let Some(n) = u.name {
        conn.execute("UPDATE db_props SET name=?3 WHERE id=?1 AND db_id=?2", params![pid, id, n])?;
    }
    if let Some(o) = u.options {
        // relation wiring is server-owned
        let kind: String = conn.query_row("SELECT kind FROM db_props WHERE id=?1", [&pid], |r| r.get(0))?;
        if kind != "relation" {
            conn.execute("UPDATE db_props SET options=?3 WHERE id=?1 AND db_id=?2", params![pid, id, o.to_string()])?;
        }
    }
    if let Some(r) = u.restricted {
        if !acc.admin {
            return Err(forbidden("Space admin required to restrict properties"));
        }
        conn.execute("UPDATE db_props SET restricted=?3 WHERE id=?1 AND db_id=?2", params![pid, id, r as i64])?;
        audit(&conn, &a.user.id, "db.property_restrict", &pid, &r.to_string(), &a.ip);
    }
    if let Some(p) = u.pos {
        conn.execute("UPDATE db_props SET pos=?3 WHERE id=?1 AND db_id=?2", params![pid, id, p])?;
    }
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(load_props(&conn, &id).into_iter().find(|p| p.id == pid).ok_or_else(not_found)?))
}

pub async fn delete_prop(State(st): State<S>, a: Auth, Path((id, pid)): Path<(String, String)>) -> R<Value> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let prop = load_props(&conn, &id).into_iter().find(|p| p.id == pid).ok_or_else(not_found)?;
    if prop.kind == "title" {
        return Err(bad("The title property can't be removed"));
    }
    let mut targets = vec![(id.clone(), pid.clone())];
    if prop.kind == "relation" {
        if let (Some(t), Some(r)) = (prop.options["target"].as_str(), prop.options["reverse"].as_str()) {
            if r != pid {
                targets.push((t.to_string(), r.to_string()));
            }
        }
    }
    for (db_id, p) in targets {
        conn.execute("DELETE FROM db_props WHERE id=?1", [&p])?;
        for mut r in load_rows(&conn, &db_id) {
            if r.values.remove(&p).is_some() {
                save_row_values(&conn, &r.id, &r.values)?;
            }
        }
        realtime::publish(&st, &db_id, WsMsg::DbChanged { from: String::new() });
    }
    ok()
}

#[derive(Deserialize, Default)]
pub struct RowReq {
    #[serde(default)]
    values: Map<String, Value>,
    pos: Option<f64>,
}

pub fn insert_row(conn: &Connection, db_id: &str, values: &Map<String, Value>, user: &str) -> rusqlite::Result<String> {
    let max: f64 = conn.query_row("SELECT COALESCE(MAX(pos),0) FROM db_rows WHERE db_id=?1", [db_id], |r| r.get(0))?;
    let rid = db::uid();
    let now = db::now();
    conn.execute(
        "INSERT INTO db_rows(id,db_id,vals,pos,created_by,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",
        params![rid, db_id, Value::Object(values.clone()).to_string(), max + 1024.0, user, now],
    )?;
    Ok(rid)
}

pub async fn add_row(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(r): Json<RowReq>) -> R<DbRow> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    ensure_db(&conn, &id)?;
    let rid = insert_row(&conn, &id, &Map::new(), &a.user.id)?;
    apply_values(&st, &conn, &rid, r.values)?;
    touch_page(&conn, &id, &a.user.id);
    search::reindex(&conn, &id);
    automation::fire(&st, &conn, "row_created", &id, &a.user.id, &rid);
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(load_row(&conn, &rid)?))
}

/// Merge values into a row, keep relations symmetric and refresh AI summaries.
fn apply_values(st: &S, conn: &Connection, rid: &str, values: Map<String, Value>) -> Result<(), AppError> {
    let mut row = load_row(conn, rid)?;
    let props = load_props(conn, &row.db_id);
    for (k, v) in values {
        let Some(prop) = props.iter().find(|p| p.id == k) else { continue };
        if prop.kind == "ai_summary" {
            continue;
        }
        if prop.kind == "relation" {
            let new: Vec<String> = v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let old: Vec<String> = row
                .values
                .get(&k)
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let target = prop.options["target"].as_str().unwrap_or_default().to_string();
            let reverse = prop.options["reverse"].as_str().unwrap_or_default().to_string();
            for t in new.iter().filter(|t| !old.contains(t)) {
                sync_reverse(conn, t, &reverse, rid, true)?;
            }
            for t in old.iter().filter(|t| !new.contains(t)) {
                sync_reverse(conn, t, &reverse, rid, false)?;
            }
            if !target.is_empty() && target != row.db_id {
                realtime::publish(st, &target, WsMsg::DbChanged { from: String::new() });
            }
            row.values.insert(k, json!(new));
        } else if v.is_null() {
            row.values.remove(&k);
        } else {
            row.values.insert(k, v);
        }
    }
    save_row_values(conn, rid, &row.values)?;
    refresh_summaries(st, conn, rid);
    Ok(())
}

fn sync_reverse(conn: &Connection, target_row: &str, reverse_prop: &str, source_row: &str, add: bool) -> rusqlite::Result<()> {
    let Ok(mut t) = load_row(conn, target_row) else { return Ok(()) };
    let mut list: Vec<String> = t
        .values
        .get(reverse_prop)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    list.retain(|x| x != source_row);
    if add {
        list.push(source_row.to_string());
    }
    t.values.insert(reverse_prop.to_string(), json!(list));
    save_row_values(conn, target_row, &t.values)
}

/// Describe a row in plain text (for summaries and search).
pub fn row_text(conn: &Connection, row: &DbRow, props: &[DbProp]) -> String {
    let mut parts = vec![];
    for p in props.iter().filter(|p| p.kind != "ai_summary") {
        let Some(v) = row.values.get(&p.id) else { continue };
        let s = match p.kind.as_str() {
            "relation" => v
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str())
                        .filter_map(|id| load_row(conn, id).ok())
                        .map(|r| row_title(conn, &r))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default(),
            "person" => v.as_str().map(|id| user_name(conn, id)).unwrap_or_default(),
            "checkbox" => if v.as_bool().unwrap_or(false) { "yes".into() } else { "no".into() },
            "multi" => v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
            _ => match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            },
        };
        if !s.is_empty() {
            parts.push(format!("{}: {}", p.name, s));
        }
    }
    parts.join("; ")
}

/// Fill every ai_summary property on the row. Local summaries are computed inline; when a
/// Claude key is configured an async job upgrades the value and notifies clients.
pub fn refresh_summaries(st: &S, conn: &Connection, rid: &str) {
    let Ok(mut row) = load_row(conn, rid) else { return };
    let props = load_props(conn, &row.db_id);
    let sum_props: Vec<String> = props.iter().filter(|p| p.kind == "ai_summary").map(|p| p.id.clone()).collect();
    if sum_props.is_empty() || !st.settings().ai_enabled {
        return;
    }
    let text = row_text(conn, &row, &props);
    let local = ai::summarize_row_local(&text);
    for p in &sum_props {
        row.values.insert(p.clone(), json!(local));
    }
    let _ = save_row_values(conn, rid, &row.values);
    if st.cfg.anthropic_key.is_some() && !text.is_empty() {
        let st2 = st.clone();
        let rid = rid.to_string();
        let db_id = row.db_id.clone();
        tokio::spawn(async move {
            let prompt = format!("Summarize this database record in one short sentence (max 20 words), no preamble:\n\n{text}");
            if let Ok(s) = ai::claude(&st2, "You write terse status summaries for a team knowledge base.", &prompt, 200).await {
                let conn = st2.db();
                if let Ok(mut row) = load_row(&conn, &rid) {
                    for p in &sum_props {
                        row.values.insert(p.clone(), json!(s.trim()));
                    }
                    let _ = save_row_values(&conn, &rid, &row.values);
                }
                drop(conn);
                realtime::publish(&st2, &db_id, WsMsg::DbChanged { from: String::new() });
            }
        });
    }
}

pub async fn update_row(State(st): State<S>, a: Auth, Path((id, rid)): Path<(String, String)>, Json(r): Json<RowReq>) -> R<DbRow> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let row = load_row(&conn, &rid)?;
    if row.db_id != id {
        return Err(not_found());
    }
    if let Some(p) = r.pos {
        conn.execute("UPDATE db_rows SET pos=?2 WHERE id=?1", params![rid, p])?;
    }
    apply_values(&st, &conn, &rid, r.values)?;
    touch_page(&conn, &id, &a.user.id);
    search::reindex(&conn, &id);
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(load_row(&conn, &rid)?))
}

pub async fn delete_row(State(st): State<S>, a: Auth, Path((id, rid)): Path<(String, String)>) -> R<Value> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    let row = load_row(&conn, &rid)?;
    if row.db_id != id {
        return Err(not_found());
    }
    remove_row(&st, &conn, &id, &row)?;
    search::reindex(&conn, &id);
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    ok()
}

/// Delete a row and take it out of every related row's relation.
fn remove_row(st: &S, conn: &Connection, db_id: &str, row: &DbRow) -> Result<(), AppError> {
    for p in load_props(conn, db_id).iter().filter(|p| p.kind == "relation") {
        let reverse = p.options["reverse"].as_str().unwrap_or_default();
        if let Some(Value::Array(ids)) = row.values.get(&p.id) {
            for t in ids.iter().filter_map(|x| x.as_str()) {
                sync_reverse(conn, t, reverse, &row.id, false)?;
            }
        }
        if let Some(t) = p.options["target"].as_str() {
            realtime::publish(st, t, WsMsg::DbChanged { from: String::new() });
        }
    }
    conn.execute("DELETE FROM db_rows WHERE id=?1", [&row.id])?;
    Ok(())
}

pub async fn summarize_row(State(st): State<S>, a: Auth, Path((id, rid)): Path<(String, String)>) -> R<DbRow> {
    if !st.settings().ai_enabled {
        return Err(forbidden(crate::api_ai::AI_OFF));
    }
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    if load_row(&conn, &rid)?.db_id != id {
        return Err(not_found());
    }
    refresh_summaries(&st, &conn, &rid);
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(load_row(&conn, &rid)?))
}

#[derive(Deserialize)]
pub struct ToTask {
    db_id: String,
}

/// Turn a whiteboard sticky note into a tracked row in a database.
pub async fn sticky_to_task(State(st): State<S>, a: Auth, Path((id, eid)): Path<(String, String)>, Json(t): Json<ToTask>) -> R<Value> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    require_edit(&conn, &a.user, &t.db_id)?;
    ensure_db(&conn, &t.db_id)?;
    let (text, props): (String, String) =
        conn.query_row("SELECT text, props FROM wb_elements WHERE id=?1 AND page_id=?2", params![eid, id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let dbprops = load_props(&conn, &t.db_id);
    let mut vals = Map::new();
    let plain = codex_core::text::strip_html(&text);
    if let Some(tp) = dbprops.iter().find(|p| p.kind == "title") {
        vals.insert(tp.id.clone(), json!(if plain.trim().is_empty() { "Untitled task" } else { plain.trim() }));
    }
    if let Some(sp) = dbprops.iter().find(|p| p.kind == "select" && p.name.to_lowercase().contains("status")) {
        if let Some(first) = sp.options["options"].as_array().and_then(|a| a.first()).and_then(|o| o["name"].as_str()) {
            vals.insert(sp.id.clone(), json!(first));
        }
    }
    if let Some(pp) = dbprops.iter().find(|p| p.kind == "person") {
        vals.insert(pp.id.clone(), json!(a.user.id));
    }
    let board_title: String = conn.query_row("SELECT title FROM pages WHERE id=?1", [&id], |r| r.get(0))?;
    if let Some(np) = dbprops.iter().find(|p| p.kind == "text") {
        vals.insert(np.id.clone(), json!(format!("From whiteboard “{board_title}”")));
    }
    let rid = insert_row(&conn, &t.db_id, &Map::new(), &a.user.id)?;
    apply_values(&st, &conn, &rid, vals)?;
    let mut p: Value = serde_json::from_str(&props).unwrap_or(json!({}));
    p["task"] = json!({"db_id": t.db_id, "row_id": rid});
    conn.execute("UPDATE wb_elements SET props=?2, ts=?3 WHERE id=?1", params![eid, p.to_string(), db::now()])?;
    let el = crate::api_pages::load_elements(&conn, &id).into_iter().find(|e| e.id == eid);
    if let Some(el) = el {
        realtime::publish(&st, &id, WsMsg::El { from: String::new(), el });
    }
    search::reindex(&conn, &t.db_id);
    automation::fire(&st, &conn, "row_created", &t.db_id, &a.user.id, &rid);
    realtime::publish(&st, &t.db_id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(json!({"row_id": rid, "db_id": t.db_id})))
}

// ---------------------------------------------------------------- public read API (v1)

fn v1_value(conn: &Connection, p: &DbProp, v: &Value) -> Value {
    match p.kind.as_str() {
        "person" => v.as_str().map(|id| json!({"id": id, "name": user_name(conn, id)})).unwrap_or(Value::Null),
        "relation" => json!(v
            .as_array()
            .map(|a| a
                .iter()
                .filter_map(|x| x.as_str())
                .map(|id| json!({"id": id, "title": load_row(conn, id).map(|r| row_title(conn, &r)).unwrap_or_default()}))
                .collect::<Vec<_>>())
            .unwrap_or_default()),
        _ => v.clone(),
    }
}

pub async fn v1_db(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    let acc = require_view(&conn, &a.user, &id)?;
    ensure_db(&conn, &id)?;
    let meta = load_page(&conn, &id)?;
    let data = load_db(&conn, &id, can_see_restricted(&a.user, &acc))?;
    Ok(Json(json!({
        "id": id, "title": meta.title, "updated_at": meta.updated_at,
        "properties": data.props.iter().map(|p| json!({"id": p.id, "name": p.name, "type": p.kind})).collect::<Vec<_>>(),
        "row_count": data.rows.len(),
    })))
}

pub async fn v1_rows(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    let acc = require_view(&conn, &a.user, &id)?;
    ensure_db(&conn, &id)?;
    let data = load_db(&conn, &id, can_see_restricted(&a.user, &acc))?;
    let rows: Vec<Value> = data
        .rows
        .iter()
        .map(|r| {
            let mut m = Map::new();
            for p in &data.props {
                if let Some(v) = r.values.get(&p.id) {
                    m.insert(p.name.clone(), v1_value(&conn, p, v));
                }
            }
            json!({"id": r.id, "created_at": r.created_at, "updated_at": r.updated_at, "properties": m})
        })
        .collect();
    Ok(Json(json!({"database_id": id, "results": rows})))
}

#[derive(Deserialize)]
pub struct BulkReq {
    ids: Vec<String>,
    #[serde(default)]
    values: Map<String, Value>,
    #[serde(default)]
    delete: bool,
}

/// Change or delete many rows at once (the table's selection bar).
pub async fn bulk_rows(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(r): Json<BulkReq>) -> R<Value> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    if r.ids.len() > 2000 {
        return Err(bad("Select at most 2,000 rows at a time"));
    }
    let mut n = 0;
    for rid in &r.ids {
        let Ok(row) = load_row(&conn, rid) else { continue };
        if row.db_id != id {
            continue;
        }
        if r.delete {
            remove_row(&st, &conn, &id, &row)?;
        } else {
            apply_values(&st, &conn, rid, r.values.clone())?;
        }
        n += 1;
    }
    touch_page(&conn, &id, &a.user.id);
    search::reindex(&conn, &id);
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(json!({ "changed": n })))
}

#[derive(Deserialize)]
pub struct CsvReq {
    csv: String,
}

/// Import rows from CSV. Columns match existing properties by name (any case); new
/// columns become properties typed from their values (number, date, select…).
pub async fn import_csv(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(r): Json<CsvReq>) -> R<Value> {
    let conn = st.db();
    require_edit(&conn, &a.user, &id)?;
    ensure_db(&conn, &id)?;
    let table = crate::import::notion::parse_csv(&r.csv);
    let Some((header, body)) = table.split_first() else { return Err(bad("The file is empty")) };
    if body.len() > 5000 {
        return Err(bad("Import at most 5,000 rows at a time"));
    }
    let mut props = load_props(&conn, &id);
    let mut max: f64 = conn.query_row("SELECT COALESCE(MAX(pos),0) FROM db_props WHERE db_id=?1", [&id], |r| r.get(0))?;
    let mut created = 0;
    // column index -> property
    let mut cols: Vec<Option<DbProp>> = vec![];
    for (i, name) in header.iter().enumerate() {
        let name = name.trim();
        if name.is_empty() {
            cols.push(None);
            continue;
        }
        if let Some(p) = props.iter().find(|p| p.name.eq_ignore_ascii_case(name)) {
            cols.push(Some(p.clone()));
            continue;
        }
        let values: Vec<&str> = body.iter().filter_map(|row| row.get(i).map(|s| s.as_str())).collect();
        let (kind, options) = crate::import::infer_column(&values);
        max += 1024.0;
        let pid = db::uid();
        conn.execute(
            "INSERT INTO db_props(id,db_id,name,kind,options,pos) VALUES(?1,?2,?3,?4,?5,?6)",
            params![pid, id, name, kind, options.to_string(), max],
        )?;
        created += 1;
        let p = DbProp { id: pid, name: name.to_string(), kind, options, ..Default::default() };
        props.push(p.clone());
        cols.push(Some(p));
    }
    let mut rows = 0;
    for line in body {
        let mut values = Map::new();
        for (i, raw) in line.iter().enumerate() {
            let Some(Some(p)) = cols.get(i) else { continue };
            if raw.trim().is_empty() {
                continue;
            }
            let v = match p.kind.as_str() {
                "title" | "text" | "url" | "select" => json!(raw.trim()),
                "person" | "relation" | "ai_summary" => continue,
                k => crate::import::cell_value(k, raw.trim()),
            };
            values.insert(p.id.clone(), v);
        }
        if values.is_empty() {
            continue;
        }
        insert_row(&conn, &id, &values, &a.user.id)?;
        rows += 1;
    }
    touch_page(&conn, &id, &a.user.id);
    search::reindex(&conn, &id);
    audit(&conn, &a.user.id, "db.import_csv", &id, &format!("{rows} rows"), &a.ip);
    realtime::publish(&st, &id, WsMsg::DbChanged { from: String::new() });
    Ok(Json(json!({ "rows": rows, "properties_created": created })))
}
