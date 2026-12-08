use crate::{common::*, db, S};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use codex_core::*;
use rusqlite::{params, Connection};
use serde::Deserialize;
use std::collections::HashMap;

fn space_row(r: &rusqlite::Row) -> rusqlite::Result<Space> {
    Ok(Space {
        id: r.get(0)?,
        key: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        icon: r.get(4)?,
        region: r.get(5)?,
        default_role: r.get(6)?,
        archived: r.get::<_, i64>(7)? != 0,
        created_at: r.get(8)?,
        my_role: String::new(),
        page_count: r.get(9)?,
    })
}

const SPACE_SQL: &str = "SELECT s.id,s.key,s.name,s.description,s.icon,s.region,s.default_role,s.archived,s.created_at,
  (SELECT COUNT(*) FROM pages p WHERE p.space_id=s.id AND p.archived=0) FROM spaces s";

pub fn load_space(conn: &Connection, user: &User, id: &str) -> Result<Space, AppError> {
    let mut s = conn.query_row(&format!("{SPACE_SQL} WHERE s.id=?1"), [id], space_row)?;
    s.my_role = space_role(conn, user, id).ok_or_else(|| forbidden("You don't have access to this space"))?;
    Ok(s)
}

pub fn list_spaces(conn: &Connection, user: &User) -> Vec<Space> {
    let all: Vec<Space> = conn
        .prepare(&format!("{SPACE_SQL} WHERE s.archived=0 ORDER BY s.name"))
        .and_then(|mut st| st.query_map([], space_row).map(|it| it.filter_map(|x| x.ok()).collect()))
        .unwrap_or_default();
    all.into_iter()
        .filter_map(|mut s| {
            s.my_role = space_role(conn, user, &s.id)?;
            Some(s)
        })
        .collect()
}

pub async fn list(State(st): State<S>, a: Auth) -> R<Vec<Space>> {
    Ok(Json(list_spaces(&st.db(), &a.user)))
}

#[derive(Deserialize)]
pub struct NewSpace {
    name: String,
    key: Option<String>,
    description: Option<String>,
    icon: Option<String>,
    region: Option<String>,
}

pub async fn create(State(st): State<S>, a: Auth, Json(n): Json<NewSpace>) -> R<Space> {
    if a.user.role == "guest" {
        return Err(forbidden("Guests cannot create spaces"));
    }
    if n.name.trim().is_empty() {
        return Err(bad("Space name is required"));
    }
    let settings = st.settings();
    let region = n.region.unwrap_or(settings.default_region.clone());
    if !settings.regions.contains(&region) {
        return Err(bad(format!("Region '{region}' is not enabled for this organization")));
    }
    let conn = st.db();
    let key = n
        .key
        .filter(|k| !k.trim().is_empty())
        .unwrap_or_else(|| n.name.split_whitespace().filter_map(|w| w.chars().next()).collect::<String>())
        .to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .collect::<String>();
    let mut key = if key.is_empty() { "SPACE".to_string() } else { key };
    let base = key.clone();
    let mut i = 1;
    while conn.query_row("SELECT 1 FROM spaces WHERE key=?1", [&key], |_| Ok(())).is_ok() {
        i += 1;
        key = format!("{base}{i}");
    }
    let id = db::uid();
    conn.execute(
        "INSERT INTO spaces(id,key,name,description,icon,region,created_by,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, key, n.name.trim(), n.description.unwrap_or_default(), n.icon.unwrap_or("📘".into()), region, a.user.id, db::now()],
    )?;
    conn.execute("INSERT INTO space_members(space_id,user_id,role) VALUES(?1,?2,'admin')", params![id, a.user.id])?;
    // every space starts with an overview page
    let pid = db::uid();
    let now = db::now();
    conn.execute(
        "INSERT INTO pages(id,space_id,title,icon,kind,status,pos,created_by,created_at,updated_by,updated_at) VALUES(?1,?2,?3,'🏠','page','draft',1024,?4,?5,?4,?5)",
        params![pid, id, format!("{} overview", n.name.trim()), a.user.id, now],
    )?;
    conn.execute(
        "INSERT INTO blocks(id,page_id,pos,kind,text,props,ts,updated_by) VALUES(?1,?2,1024,'p',?3,'{}',?4,?5)",
        params![db::uid(), pid, "Welcome to your new space. Use <b>/</b> to add content.", now, a.user.id],
    )?;
    audit(&conn, &a.user.id, "space.create", &id, &key, &a.ip);
    Ok(Json(load_space(&conn, &a.user, &id)?))
}

pub async fn get_one(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Space> {
    Ok(Json(load_space(&st.db(), &a.user, &id)?))
}

#[derive(Deserialize)]
pub struct SpaceUpdate {
    name: Option<String>,
    description: Option<String>,
    icon: Option<String>,
    default_role: Option<String>,
    region: Option<String>,
}

pub async fn update(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(u): Json<SpaceUpdate>) -> R<Space> {
    let conn = st.db();
    let s = load_space(&conn, &a.user, &id)?;
    if s.my_role != "admin" {
        return Err(forbidden("Space admin required"));
    }
    if let Some(v) = u.name {
        conn.execute("UPDATE spaces SET name=?2 WHERE id=?1", params![id, v])?;
    }
    if let Some(v) = u.description {
        conn.execute("UPDATE spaces SET description=?2 WHERE id=?1", params![id, v])?;
    }
    if let Some(v) = u.icon {
        conn.execute("UPDATE spaces SET icon=?2 WHERE id=?1", params![id, v])?;
    }
    if let Some(v) = u.default_role {
        if !["none", "viewer", "commenter", "editor"].contains(&v.as_str()) {
            return Err(bad("Invalid default role"));
        }
        conn.execute("UPDATE spaces SET default_role=?2 WHERE id=?1", params![id, v])?;
        audit(&conn, &a.user.id, "space.default_role", &id, &v, &a.ip);
    }
    if let Some(v) = u.region {
        if !st.settings().regions.contains(&v) {
            return Err(bad("Region not enabled"));
        }
        conn.execute("UPDATE spaces SET region=?2 WHERE id=?1", params![id, v])?;
        audit(&conn, &a.user.id, "space.region", &id, &v, &a.ip);
    }
    Ok(Json(load_space(&conn, &a.user, &id)?))
}

pub async fn remove(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<serde_json::Value> {
    let conn = st.db();
    let s = load_space(&conn, &a.user, &id)?;
    if s.my_role != "admin" {
        return Err(forbidden("Space admin required"));
    }
    conn.execute("UPDATE spaces SET archived=1 WHERE id=?1", [&id])?;
    audit(&conn, &a.user.id, "space.archive", &id, &s.key, &a.ip);
    ok()
}

#[derive(Deserialize)]
pub struct TreeQ {
    archived: Option<bool>,
}

pub async fn tree(State(st): State<S>, a: Auth, Path(id): Path<String>, Query(q): Query<TreeQ>) -> R<Vec<PageMeta>> {
    let conn = st.db();
    load_space(&conn, &a.user, &id)?;
    let archived = if q.archived.unwrap_or(false) { 1 } else { 0 };
    let mut pages = query_pages(&conn, &a.user, "space_id=?1 AND archived=?2 ORDER BY pos", &[&id, &archived]);
    // mark restricted pages so the tree can show a lock
    let restricted: HashMap<String, bool> = conn
        .prepare("SELECT DISTINCT page_id FROM page_restrictions")?
        .query_map([], |r| r.get::<_, String>(0))?
        .filter_map(|x| x.ok())
        .map(|id| (id, true))
        .collect();
    for p in pages.iter_mut() {
        p.restricted = restricted.contains_key(&p.id);
    }
    Ok(Json(pages))
}

pub async fn members(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Vec<SpaceMember>> {
    let conn = st.db();
    load_space(&conn, &a.user, &id)?;
    let mut stmt = conn.prepare(
        "SELECT m.user_id, u.name, u.email, m.role FROM space_members m JOIN users u ON u.id=m.user_id WHERE m.space_id=?1 ORDER BY u.name",
    )?;
    let rows = stmt
        .query_map([&id], |r| Ok(SpaceMember { user_id: r.get(0)?, name: r.get(1)?, email: r.get(2)?, role: r.get(3)? }))?
        .filter_map(|x| x.ok())
        .collect();
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct SetMember {
    user_id: String,
    role: String,
}

pub async fn set_member(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(m): Json<SetMember>) -> R<serde_json::Value> {
    let conn = st.db();
    let s = load_space(&conn, &a.user, &id)?;
    if s.my_role != "admin" {
        return Err(forbidden("Space admin required"));
    }
    if m.role == "none" {
        conn.execute("DELETE FROM space_members WHERE space_id=?1 AND user_id=?2", params![id, m.user_id])?;
    } else {
        if role_rank(&m.role) == 0 {
            return Err(bad("Invalid role"));
        }
        conn.execute(
            "INSERT INTO space_members(space_id,user_id,role) VALUES(?1,?2,?3) ON CONFLICT(space_id,user_id) DO UPDATE SET role=excluded.role",
            params![id, m.user_id, m.role],
        )?;
        notify(&conn, &m.user_id, "access", &format!("You were added to {}", s.name), &format!("Role: {}", m.role), &format!("#/space/{id}"));
    }
    audit(&conn, &a.user.id, "space.member", &id, &format!("{} => {}", m.user_id, m.role), &a.ip);
    ok()
}
