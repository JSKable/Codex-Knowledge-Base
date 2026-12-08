//! SCIM 2.0 user provisioning (RFC 7643/7644) for identity providers such as Okta or Entra ID.

use crate::{api_admin::sha, auth, common::*, db, S};
use axum::{
    extract::{Path, Query, State},
    http::{request::Parts, StatusCode},
    extract::FromRequestParts,
    Json,
};
use codex_core::User;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

pub struct ScimAuth;

impl FromRequestParts<S> for ScimAuth {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &S) -> Result<Self, AppError> {
        let s = st.settings();
        if !s.scim_enabled {
            return Err(AppError(StatusCode::NOT_FOUND, "SCIM is disabled".into()));
        }
        let t = bearer(parts).ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "Bearer token required".into()))?;
        let expected: Option<String> = db::get_setting(&st.db(), "scim_token_hash").and_then(|v| serde_json::from_str(&v).ok());
        if expected.as_deref() != Some(sha(&t).as_str()) {
            return Err(AppError(StatusCode::UNAUTHORIZED, "Invalid SCIM token".into()));
        }
        Ok(ScimAuth)
    }
}

fn to_scim(u: &User, base: &str) -> Value {
    let mut parts = u.name.splitn(2, ' ');
    let given = parts.next().unwrap_or("");
    let family = parts.next().unwrap_or("");
    json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
        "id": u.id,
        "userName": u.email,
        "displayName": u.name,
        "name": {"givenName": given, "familyName": family, "formatted": u.name},
        "emails": [{"value": u.email, "primary": true, "type": "work"}],
        "active": !u.disabled,
        "meta": {"resourceType": "User", "location": format!("{base}/scim/v2/Users/{}", u.id)},
    })
}

pub async fn config(_s: ScimAuth) -> Json<Value> {
    Json(json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "patch": {"supported": true}, "bulk": {"supported": false}, "filter": {"supported": true, "maxResults": 200},
        "changePassword": {"supported": false}, "sort": {"supported": false}, "etag": {"supported": false},
        "authenticationSchemes": [{"type": "oauthbearertoken", "name": "Bearer token", "description": "Token from Admin → Identity"}],
    }))
}

#[derive(Deserialize)]
pub struct ListQ {
    filter: Option<String>,
    #[serde(rename = "startIndex")]
    start_index: Option<i64>,
    count: Option<i64>,
}

pub async fn list(State(st): State<S>, _s: ScimAuth, Query(q): Query<ListQ>) -> R<Value> {
    let conn = st.db();
    let mut users: Vec<User> = conn
        .prepare(&format!("SELECT {USER_COLS} FROM users ORDER BY created_at"))?
        .query_map([], user_row)?
        .flatten()
        .collect();
    if let Some(f) = q.filter {
        // supports: userName eq "x"
        if let Some(v) = f.split(" eq ").nth(1) {
            let v = v.trim().trim_matches('"').to_lowercase();
            users.retain(|u| u.email == v);
        }
    }
    let start = q.start_index.unwrap_or(1).max(1) as usize;
    let count = q.count.unwrap_or(100).clamp(0, 200) as usize;
    let total = users.len();
    let page: Vec<Value> = users.iter().skip(start - 1).take(count).map(|u| to_scim(u, &st.cfg.public_url)).collect();
    Ok(Json(json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
        "totalResults": total, "startIndex": start, "itemsPerPage": page.len(), "Resources": page,
    })))
}

pub async fn get_one(State(st): State<S>, _s: ScimAuth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    Ok(Json(to_scim(&load_user(&conn, &id)?, &st.cfg.public_url)))
}

fn email_of(v: &Value) -> String {
    v["emails"].as_array().and_then(|a| a.first()).and_then(|e| e["value"].as_str()).or(v["userName"].as_str()).unwrap_or("").to_string()
}

fn name_of(v: &Value) -> String {
    v["displayName"]
        .as_str()
        .map(String::from)
        .or_else(|| {
            let g = v["name"]["givenName"].as_str().unwrap_or("");
            let f = v["name"]["familyName"].as_str().unwrap_or("");
            let n = format!("{g} {f}").trim().to_string();
            (!n.is_empty()).then_some(n)
        })
        .unwrap_or_default()
}

pub async fn create(State(st): State<S>, _s: ScimAuth, Json(v): Json<Value>) -> Result<(StatusCode, Json<Value>), AppError> {
    let conn = st.db();
    let email = email_of(&v);
    if conn.query_row("SELECT 1 FROM users WHERE email=?1", [email.to_lowercase()], |_| Ok(())).is_ok() {
        return Err(AppError(StatusCode::CONFLICT, "User already exists".into()));
    }
    let u = auth::create_user(&conn, &email, &name_of(&v), None, "member")?;
    if let Some(ext) = v["externalId"].as_str() {
        conn.execute("UPDATE users SET external_id=?2 WHERE id=?1", params![u.id, ext])?;
    } else {
        conn.execute("UPDATE users SET external_id='scim' WHERE id=?1", [&u.id])?;
    }
    if v["active"].as_bool() == Some(false) {
        conn.execute("UPDATE users SET disabled=1 WHERE id=?1", [&u.id])?;
    }
    audit(&conn, "scim", "scim.user_create", &u.email, "", "");
    let u = load_user(&conn, &u.id)?;
    Ok((StatusCode::CREATED, Json(to_scim(&u, &st.cfg.public_url))))
}

fn set_active(conn: &rusqlite::Connection, id: &str, active: bool) -> rusqlite::Result<()> {
    conn.execute("UPDATE users SET disabled=?2 WHERE id=?1", params![id, (!active) as i64])?;
    if !active {
        conn.execute("DELETE FROM sessions WHERE user_id=?1", [id])?;
    }
    audit(conn, "scim", if active { "scim.user_activate" } else { "scim.user_deactivate" }, id, "", "");
    Ok(())
}

pub async fn replace(State(st): State<S>, _s: ScimAuth, Path(id): Path<String>, Json(v): Json<Value>) -> R<Value> {
    let conn = st.db();
    load_user(&conn, &id)?;
    let name = name_of(&v);
    if !name.is_empty() {
        conn.execute("UPDATE users SET name=?2 WHERE id=?1", params![id, name])?;
    }
    let email = email_of(&v).to_lowercase();
    if email.contains('@') {
        conn.execute("UPDATE users SET email=?2 WHERE id=?1", params![id, email])?;
    }
    if let Some(a) = v["active"].as_bool() {
        set_active(&conn, &id, a)?;
    }
    Ok(Json(to_scim(&load_user(&conn, &id)?, &st.cfg.public_url)))
}

pub async fn patch(State(st): State<S>, _s: ScimAuth, Path(id): Path<String>, Json(v): Json<Value>) -> R<Value> {
    let conn = st.db();
    load_user(&conn, &id)?;
    for op in v["Operations"].as_array().cloned().unwrap_or_default() {
        let path = op["path"].as_str().unwrap_or("").to_lowercase();
        let val = &op["value"];
        if path == "active" {
            let a = val.as_bool().or_else(|| val.as_str().map(|s| s.eq_ignore_ascii_case("true"))).unwrap_or(true);
            set_active(&conn, &id, a)?;
        } else if path == "displayname" {
            if let Some(n) = val.as_str() {
                conn.execute("UPDATE users SET name=?2 WHERE id=?1", params![id, n])?;
            }
        } else if path.is_empty() && val.is_object() {
            if let Some(a) = val["active"].as_bool() {
                set_active(&conn, &id, a)?;
            }
            if let Some(n) = val["displayName"].as_str() {
                conn.execute("UPDATE users SET name=?2 WHERE id=?1", params![id, n])?;
            }
        }
    }
    Ok(Json(to_scim(&load_user(&conn, &id)?, &st.cfg.public_url)))
}

pub async fn remove(State(st): State<S>, _s: ScimAuth, Path(id): Path<String>) -> Result<StatusCode, AppError> {
    let conn = st.db();
    // deprovision = deactivate (content authorship is preserved)
    set_active(&conn, &id, false)?;
    Ok(StatusCode::NO_CONTENT)
}
