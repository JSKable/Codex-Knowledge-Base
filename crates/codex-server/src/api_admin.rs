use crate::{auth, common::*, db, S};
use axum::{
    extract::{Path, Query, State},
    Json,
};
use codex_core::*;
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn get<T: serde::de::DeserializeOwned + Default>(conn: &Connection, k: &str) -> T {
    db::get_setting(conn, k).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

pub fn load_settings(conn: &Connection) -> OrgSettings {
    OrgSettings {
        org_name: get(conn, "org_name"),
        ip_allowlist: get(conn, "ip_allowlist"),
        regions: get(conn, "regions"),
        default_region: get(conn, "default_region"),
        oidc_issuer: get(conn, "oidc_issuer"),
        oidc_client_id: get(conn, "oidc_client_id"),
        oidc_client_secret: get(conn, "oidc_client_secret"),
        sso_enforced: get(conn, "sso_enforced"),
        scim_enabled: get(conn, "scim_enabled"),
        public_links_enabled: get(conn, "public_links_enabled"),
        public_link_max_days: get(conn, "public_link_max_days"),
        guest_access_enabled: get(conn, "guest_access_enabled"),
        ai_enabled: get(conn, "ai_enabled"),
        connectors_enabled: db::get_setting(conn, "connectors_enabled").map(|v| v != "false").unwrap_or(true),
    }
}

pub async fn users(State(st): State<S>, a: Auth) -> R<Vec<AdminUserRow>> {
    require_admin(&a)?;
    Ok(Json(list_users(&st.db())?))
}

/// Everyone in the org with when they were last active; `last_seen` is `None`
/// for people who have never viewed a page.
fn list_users(conn: &Connection) -> rusqlite::Result<Vec<AdminUserRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLS}, (SELECT MAX(at) FROM views WHERE user_id=users.id), external_id IS NOT NULL FROM users ORDER BY created_at"
    ))?;
    let rows = stmt
        .query_map([], |r| Ok(AdminUserRow { user: user_row(r)?, last_seen: r.get(9)?, provisioned: r.get(10)? }))?
        .flatten()
        .collect();
    Ok(rows)
}

#[derive(Deserialize)]
pub struct NewUser {
    email: String,
    name: String,
    role: String,
    password: Option<String>,
}

pub async fn create_user(State(st): State<S>, a: Auth, Json(n): Json<NewUser>) -> R<Value> {
    require_admin(&a)?;
    if !["admin", "member", "guest"].contains(&n.role.as_str()) {
        return Err(bad("Invalid role"));
    }
    if n.role == "guest" && !st.settings().guest_access_enabled {
        return Err(forbidden("Guest access is disabled"));
    }
    let conn = st.db();
    let pw = n.password.filter(|p| p.len() >= 8).unwrap_or_else(|| db::token()[..12].to_string());
    let u = auth::create_user(&conn, &n.email, &n.name, Some(&pw), &n.role)?;
    notify(&conn, &u.id, "welcome", &format!("Welcome to {}", st.settings().org_name), "Start from your home page.", "#/");
    audit(&conn, &a.user.id, "user.create", &u.email, &n.role, &a.ip);
    Ok(Json(json!({"user": u, "temporary_password": pw})))
}

#[derive(Deserialize)]
pub struct UserUpdate {
    role: Option<String>,
    ring: Option<String>,
    disabled: Option<bool>,
}

/// Give someone a new temporary password (they forgot theirs). Signs them out everywhere.
pub async fn reset_password(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    require_admin(&a)?;
    let conn = st.db();
    let email: String = conn.query_row("SELECT email FROM users WHERE id=?1", [&id], |r| r.get(0))?;
    let pw = db::token()[..12].to_string();
    conn.execute("UPDATE users SET password_hash=?2 WHERE id=?1", params![id, auth::hash_password(&pw)])?;
    conn.execute("DELETE FROM sessions WHERE user_id=?1 AND kind='session'", [&id])?;
    audit(&conn, &a.user.id, "user.password_reset", &email, "", &a.ip);
    Ok(Json(json!({ "email": email, "temporary_password": pw })))
}

pub async fn update_user(State(st): State<S>, a: Auth, Path(id): Path<String>, Json(u): Json<UserUpdate>) -> R<User> {
    require_admin(&a)?;
    let conn = st.db();
    if let Some(r) = u.role {
        if !["admin", "member", "guest"].contains(&r.as_str()) {
            return Err(bad("Invalid role"));
        }
        if id == a.user.id && r != "admin" {
            return Err(bad("You can't remove your own admin role"));
        }
        conn.execute("UPDATE users SET role=?2 WHERE id=?1", params![id, r])?;
        audit(&conn, &a.user.id, "user.role", &id, &r, &a.ip);
    }
    if let Some(r) = u.ring {
        if !["stable", "preview", "canary"].contains(&r.as_str()) {
            return Err(bad("Invalid release ring"));
        }
        conn.execute("UPDATE users SET ring=?2 WHERE id=?1", params![id, r])?;
        audit(&conn, &a.user.id, "user.ring", &id, &r, &a.ip);
    }
    if let Some(d) = u.disabled {
        if id == a.user.id {
            return Err(bad("You can't deactivate yourself"));
        }
        conn.execute("UPDATE users SET disabled=?2 WHERE id=?1", params![id, d as i64])?;
        if d {
            conn.execute("DELETE FROM sessions WHERE user_id=?1", [&id])?;
        }
        audit(&conn, &a.user.id, if d { "user.deactivate" } else { "user.reactivate" }, &id, "", &a.ip);
    }
    Ok(Json(load_user(&conn, &id)?))
}

pub async fn get_settings(State(st): State<S>, a: Auth) -> R<OrgSettings> {
    require_admin(&a)?;
    let mut s = st.settings();
    if !s.oidc_client_secret.is_empty() {
        s.oidc_client_secret = "••••••••".into();
    }
    Ok(Json(s))
}

pub async fn put_settings(State(st): State<S>, a: Auth, Json(body): Json<Value>) -> R<OrgSettings> {
    require_admin(&a)?;
    let old = st.settings();
    // Clients built before a setting existed (e.g. an older mobile app) omit it; keep the
    // stored value instead of resetting it to the default.
    let omits_ai = body.get("ai_enabled").is_none();
    let omits_connectors = body.get("connectors_enabled").is_none();
    let mut s: OrgSettings = serde_json::from_value(body).map_err(|e| bad(format!("Invalid settings: {e}")))?;
    if omits_ai {
        s.ai_enabled = old.ai_enabled;
    }
    if omits_connectors {
        s.connectors_enabled = old.connectors_enabled;
    }
    if s.oidc_client_secret == "••••••••" {
        s.oidc_client_secret = old.oidc_client_secret.clone();
    }
    s.ip_allowlist = s.ip_allowlist.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    for entry in &s.ip_allowlist {
        let ip = entry.split('/').next().unwrap_or("");
        if ip.parse::<std::net::IpAddr>().is_err() {
            return Err(bad(format!("Invalid IP/CIDR: {entry}")));
        }
    }
    if !s.ip_allowlist.is_empty() && !ip_allowed(&a.ip, &s.ip_allowlist) {
        return Err(bad(format!("This allowlist would block your current address ({}). Add it first.", a.ip)));
    }
    if s.regions.is_empty() {
        return Err(bad("At least one region is required"));
    }
    if !s.regions.contains(&s.default_region) {
        s.default_region = s.regions[0].clone();
    }
    {
    let conn = st.db();
    let put = |k: &str, v: Value| db::set_setting(&conn, k, &v.to_string());
    put("org_name", json!(s.org_name));
    put("ip_allowlist", json!(s.ip_allowlist));
    put("regions", json!(s.regions));
    put("default_region", json!(s.default_region));
    put("oidc_issuer", json!(s.oidc_issuer.trim_end_matches('/')));
    put("oidc_client_id", json!(s.oidc_client_id));
    put("oidc_client_secret", json!(s.oidc_client_secret));
    put("sso_enforced", json!(s.sso_enforced));
    put("scim_enabled", json!(s.scim_enabled));
    put("public_links_enabled", json!(s.public_links_enabled));
    put("public_link_max_days", json!(s.public_link_max_days.max(1)));
    put("guest_access_enabled", json!(s.guest_access_enabled));
    put("ai_enabled", json!(s.ai_enabled));
    put("connectors_enabled", json!(s.connectors_enabled));
    // record what changed, without secrets
    let mut changed = vec![];
    if old.ip_allowlist != s.ip_allowlist {
        changed.push(format!("ip_allowlist={:?}", s.ip_allowlist));
    }
    if old.sso_enforced != s.sso_enforced {
        changed.push(format!("sso_enforced={}", s.sso_enforced));
    }
    if old.regions != s.regions {
        changed.push(format!("regions={:?}", s.regions));
    }
    if old.oidc_issuer != s.oidc_issuer || old.oidc_client_id != s.oidc_client_id {
        changed.push("oidc".into());
    }
    if old.public_links_enabled != s.public_links_enabled {
        changed.push(format!("public_links={}", s.public_links_enabled));
    }
    if old.ai_enabled != s.ai_enabled {
        changed.push(format!("ai_enabled={}", s.ai_enabled));
    }
    audit(&conn, &a.user.id, "settings.update", "org", &changed.join("; "), &a.ip);
    let fresh = load_settings(&conn);
    *st.settings.write().unwrap_or_else(|e| e.into_inner()) = fresh.clone();
    }
    get_settings(State(st), a).await
}

#[derive(Deserialize)]
pub struct AuditQ {
    q: Option<String>,
    limit: Option<i64>,
    /// user id of whoever did it
    actor: Option<String>,
    /// action prefix, e.g. "page" or "user.role"
    action: Option<String>,
    /// only the last N days
    days: Option<String>,
}

pub async fn audit_list(State(st): State<S>, a: Auth, Query(q): Query<AuditQ>) -> R<Vec<AuditEntry>> {
    require_admin(&a)?;
    let conn = st.db();
    let like = format!("%{}%", q.q.unwrap_or_default());
    let actor = q.actor.filter(|s| !s.is_empty()).unwrap_or_default();
    let action = format!("{}%", q.action.unwrap_or_default());
    let since = q.days.as_deref().and_then(|d| d.parse::<i64>().ok()).filter(|d| *d > 0).map(|d| db::now() - d * 86_400_000).unwrap_or(0);
    let mut stmt = conn.prepare(
        "SELECT l.id, l.at, COALESCE(u.name, l.actor), l.action, l.target, l.detail, l.ip, l.hash FROM audit_log l LEFT JOIN users u ON u.id=l.actor
         WHERE (l.action LIKE ?1 OR l.detail LIKE ?1 OR l.target LIKE ?1 OR u.name LIKE ?1)
           AND (?3 = '' OR l.actor = ?3) AND l.action LIKE ?4 AND l.at >= ?5
         ORDER BY l.id DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![like, q.limit.unwrap_or(200).clamp(1, 2000), actor, action, since], |r| {
            Ok(AuditEntry { id: r.get(0)?, at: r.get(1)?, actor: r.get(2)?, action: r.get(3)?, target: r.get(4)?, detail: r.get(5)?, ip: r.get(6)?, hash: r.get(7)? })
        })?
        .flatten()
        .collect();
    Ok(Json(rows))
}

/// The kinds of action in the log, for the filter menu.
pub async fn audit_actions(State(st): State<S>, a: Auth) -> R<Vec<String>> {
    require_admin(&a)?;
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT DISTINCT action FROM audit_log ORDER BY action")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.flatten().collect();
    Ok(Json(rows))
}

/// How much of the demo workspace made on first launch is still there.
pub async fn sample_content(State(st): State<S>, a: Auth) -> R<Value> {
    require_admin(&a)?;
    let conn = st.db();
    let pages: i64 = conn.query_row("SELECT COUNT(*) FROM pages WHERE id IN (SELECT id FROM sample_content WHERE kind='page')", [], |r| r.get(0))?;
    let spaces: i64 = conn.query_row("SELECT COUNT(*) FROM spaces WHERE id IN (SELECT id FROM sample_content WHERE kind='space')", [], |r| r.get(0))?;
    Ok(Json(json!({ "pages": pages, "spaces": spaces })))
}

/// Remove the demo pages. Pages people made inside them are kept: they move to the top of
/// their space. Demo spaces go too once nothing is left in them.
pub async fn remove_sample_content(State(st): State<S>, a: Auth) -> R<Value> {
    require_admin(&a)?;
    let conn = st.db();
    let tx = conn.unchecked_transaction()?;
    let seeded: Vec<String> = tx.prepare("SELECT id FROM pages WHERE id IN (SELECT id FROM sample_content WHERE kind='page')")?.query_map([], |r| r.get(0))?.flatten().collect();
    // keep people's own pages: lift them out from under demo pages
    tx.execute(
        "UPDATE pages SET parent_id=NULL WHERE id NOT IN (SELECT id FROM sample_content WHERE kind='page') AND parent_id IN (SELECT id FROM sample_content WHERE kind='page')",
        [],
    )?;
    for id in &seeded {
        tx.execute("DELETE FROM search_idx WHERE page_id=?1", [id])?;
        tx.execute("DELETE FROM vectors WHERE page_id=?1", [id])?;
        tx.execute("DELETE FROM pages WHERE id=?1", [id])?;
    }
    let spaces = tx.execute(
        "DELETE FROM spaces WHERE id IN (SELECT id FROM sample_content WHERE kind='space') AND NOT EXISTS (SELECT 1 FROM pages p WHERE p.space_id=spaces.id)",
        [],
    )?;
    tx.execute("DELETE FROM sample_content WHERE id NOT IN (SELECT id FROM pages) AND id NOT IN (SELECT id FROM spaces)", [])?;
    tx.commit()?;
    audit(&conn, &a.user.id, "workspace.remove_samples", "", &format!("{} pages, {spaces} spaces", seeded.len()), &a.ip);
    Ok(Json(json!({ "pages": seeded.len(), "spaces": spaces })))
}

/// Recompute the hash chain; any edited or deleted row breaks it.
pub async fn verify_audit(State(st): State<S>, a: Auth) -> R<AuditVerify> {
    require_admin(&a)?;
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT id,at,actor,action,target,detail,ip,prev_hash,hash FROM audit_log ORDER BY id")?;
    let rows: Vec<(i64, i64, String, String, String, String, String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?
        .flatten()
        .collect();
    let mut prev = "genesis".to_string();
    for (id, at, actor, action, target, detail, ip, prev_hash, hash) in &rows {
        let expect = audit_hash(&prev, *at, actor, action, target, detail, ip);
        if prev_hash != &prev || hash != &expect {
            return Ok(Json(AuditVerify { ok: false, entries: rows.len() as i64, first_bad: Some(*id) }));
        }
        prev = hash.clone();
    }
    Ok(Json(AuditVerify { ok: true, entries: rows.len() as i64, first_bad: None }))
}

pub async fn elevations(State(st): State<S>, a: Auth) -> R<Vec<Elevation>> {
    require_admin(&a)?;
    let conn = st.db();
    let mut stmt = conn.prepare(
        "SELECT e.id, COALESCE(u.name,'?'), e.page_id, COALESCE(p.title,'(deleted)'), e.justification, e.granted_at, e.expires_at
         FROM elevations e LEFT JOIN users u ON u.id=e.user_id LEFT JOIN pages p ON p.id=e.page_id ORDER BY e.granted_at DESC LIMIT 100",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Elevation { id: r.get(0)?, user_name: r.get(1)?, page_id: r.get(2)?, page_title: r.get(3)?, justification: r.get(4)?, granted_at: r.get(5)?, expires_at: r.get(6)? })
        })?
        .flatten()
        .collect();
    Ok(Json(rows))
}

pub fn sha(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

pub async fn scim_token(State(st): State<S>, a: Auth) -> R<Value> {
    require_admin(&a)?;
    let conn = st.db();
    let t = format!("scim_{}", db::token());
    db::set_setting(&conn, "scim_token_hash", &json!(sha(&t)).to_string());
    db::set_setting(&conn, "scim_enabled", "true");
    *st.settings.write().unwrap_or_else(|e| e.into_inner()) = load_settings(&conn);
    audit(&conn, &a.user.id, "scim.token_rotate", "org", "", &a.ip);
    Ok(Json(json!({"token": t, "base_url": format!("{}/scim/v2", st.cfg.public_url)})))
}

pub async fn tokens(State(st): State<S>, a: Auth) -> R<Vec<ApiToken>> {
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT token, COALESCE(name,''), created_at FROM sessions WHERE user_id=?1 AND kind='api' ORDER BY created_at DESC")?;
    let rows = stmt
        .query_map([&a.user.id], |r| {
            let t: String = r.get(0)?;
            Ok(ApiToken { token: format!("{}…{}", &t[..6], &t[t.len() - 4..]), name: r.get(1)?, created_at: r.get(2)? })
        })?
        .flatten()
        .collect();
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct NewToken {
    name: String,
}

pub async fn create_token(State(st): State<S>, a: Auth, Json(n): Json<NewToken>) -> R<ApiToken> {
    if a.user.role == "guest" {
        return Err(forbidden("Guests cannot create API tokens"));
    }
    let conn = st.db();
    let t = format!("cdx_{}", db::token());
    let now = db::now();
    conn.execute(
        "INSERT INTO sessions(token,user_id,name,kind,created_at,expires_at) VALUES(?1,?2,?3,'api',?4,0)",
        params![t, a.user.id, n.name, now],
    )?;
    audit(&conn, &a.user.id, "token.create", &n.name, "", &a.ip);
    Ok(Json(ApiToken { token: t, name: n.name, created_at: now }))
}

pub async fn delete_token(State(st): State<S>, a: Auth, Path(prefix): Path<String>) -> R<Value> {
    let conn = st.db();
    let p = prefix.split('…').next().unwrap_or("").to_string();
    if p.len() < 6 {
        return Err(bad("Invalid token"));
    }
    let n = conn.execute("DELETE FROM sessions WHERE user_id=?1 AND kind='api' AND token LIKE ?2", params![a.user.id, format!("{p}%")])?;
    audit(&conn, &a.user.id, "token.revoke", &p, &n.to_string(), &a.ip);
    ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_without_views_have_no_last_seen() {
        let conn = db::open(std::path::Path::new(":memory:")).unwrap();
        conn.execute(
            "INSERT INTO users(id,email,name,handle,color,created_at,external_id) VALUES
             ('new','new@x.io','New','new','#fff',1,NULL),('old','old@x.io','Old','old','#fff',2,'scim-1')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO views(page_id,user_id,at) VALUES('p','old',100),('p','old',250)", []).unwrap();

        let rows = list_users(&conn).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].user.id.as_str(), rows[0].last_seen, rows[0].provisioned), ("new", None, false));
        assert_eq!((rows[1].user.id.as_str(), rows[1].last_seen, rows[1].provisioned), ("old", Some(250), true));

        // What the web client receives must parse back: this was the
        // "invalid type: null, expected i64" error on the Admin page.
        let wire = serde_json::to_string(&rows).unwrap();
        assert!(wire.contains(r#""last_seen":null"#));
        let parsed: Vec<AdminUserRow> = serde_json::from_str(&wire).unwrap();
        assert_eq!(parsed, rows);
    }
}
