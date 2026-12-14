use crate::{common::*, db, S};
use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, SaltString},
    Argon2, PasswordHasher, PasswordVerifier,
};
use axum::{extract::State, Json};
use codex_core::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;

pub fn hash_password(pw: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default().hash_password(pw.as_bytes(), &salt).map(|h| h.to_string()).unwrap_or_default()
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash).map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok()).unwrap_or(false)
}

pub fn new_session(conn: &Connection, user_id: &str) -> String {
    let t = db::token();
    let now = db::now();
    let _ = conn.execute(
        "INSERT INTO sessions(token,user_id,kind,created_at,expires_at) VALUES(?1,?2,'session',?3,?4)",
        params![t, user_id, now, now + 30 * 24 * 3600 * 1000],
    );
    t
}

pub fn unique_handle(conn: &Connection, base: &str) -> String {
    let base: String = base
        .split('@')
        .next()
        .unwrap_or("user")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_')
        .collect::<String>()
        .to_lowercase();
    let base = if base.is_empty() { "user".to_string() } else { base };
    let mut h = base.clone();
    let mut i = 1;
    while conn.query_row("SELECT 1 FROM users WHERE handle=?1", [&h], |_| Ok(())).optional().ok().flatten().is_some() {
        i += 1;
        h = format!("{base}{i}");
    }
    h
}

pub fn create_user(conn: &Connection, email: &str, name: &str, password: Option<&str>, role: &str) -> Result<User, AppError> {
    let email = email.trim().to_lowercase();
    if !email.contains('@') {
        return Err(bad("Enter a valid email address"));
    }
    if conn.query_row("SELECT 1 FROM users WHERE email=?1", [&email], |_| Ok(())).optional()?.is_some() {
        return Err(bad("An account with that email already exists"));
    }
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
    let id = db::uid();
    let handle = unique_handle(conn, &email);
    let color = PRESENCE_COLORS[(count as usize) % PRESENCE_COLORS.len()];
    let hash = password.map(hash_password).unwrap_or_default();
    let name = if name.trim().is_empty() { handle.clone() } else { name.trim().to_string() };
    conn.execute(
        "INSERT INTO users(id,email,name,handle,password_hash,role,color,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, email, name, handle, hash, role, color, db::now()],
    )?;
    Ok(load_user(conn, &id)?)
}

/// Once any administrator account exists, self-service sign-up is closed and new
/// accounts can only be created by an admin (or provisioned through SSO/SCIM).
pub fn admin_exists(conn: &Connection) -> Result<bool, AppError> {
    Ok(conn.query_row("SELECT 1 FROM users WHERE role='admin' LIMIT 1", [], |_| Ok(())).optional()?.is_some())
}

pub async fn info(State(st): State<S>) -> R<ServerInfo> {
    let conn = st.db();
    let has_users: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE password_hash != ''", [], |r| r.get(0))?;
    let registration_open = !admin_exists(&conn)?;
    let s = st.settings();
    Ok(Json(ServerInfo {
        name: s.org_name.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        has_users: has_users > 0,
        registration_open,
        sso_enabled: !s.oidc_issuer.is_empty() && !s.oidc_client_id.is_empty(),
        ai_provider: if st.cfg.anthropic_key.is_some() { format!("Claude ({})", st.cfg.ai_model) } else { "Built-in (local)".into() },
        flags: {
            let mut f = vec![];
            if s.public_links_enabled {
                f.push("public_links".to_string());
            }
            if s.guest_access_enabled {
                f.push("guests".to_string());
            }
            if s.sso_enforced {
                f.push("sso_enforced".to_string());
            }
            // Clients hide AI entry points when this flag is present. Expressed as an "off"
            // flag so clients talking to older servers keep AI visible.
            if !s.ai_enabled {
                f.push("ai_off".to_string());
            }
            f
        },
    }))
}

pub async fn register(State(st): State<S>, Json(req): Json<LoginReq>) -> R<AuthResponse> {
    if req.password.len() < 8 {
        return Err(bad("Password must be at least 8 characters"));
    }
    let s = st.settings();
    let conn = st.db();
    let real_users: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE password_hash != ''", [], |r| r.get(0))?;
    if admin_exists(&conn)? {
        return Err(forbidden("Sign-up is closed. Ask your workspace administrator to create an account for you."));
    }
    if s.sso_enforced && real_users > 0 {
        return Err(forbidden("Your organization requires single sign-on"));
    }
    // first real account administers the instance
    let role = if real_users == 0 { "admin" } else { "member" };
    let user = create_user(&conn, &req.email, req.name.as_deref().unwrap_or(""), Some(&req.password), role)?;
    if real_users == 0 {
        // hand demo content to the first admin
        let _ = conn.execute("UPDATE pages SET created_by=?1, updated_by=?1 WHERE created_by='seed'", [&user.id]);
        for sql in [
            "UPDATE comments SET author_id=?1 WHERE author_id='seed'",
            "UPDATE page_versions SET created_by=?1 WHERE created_by='seed'",
            "UPDATE blocks SET updated_by=?1 WHERE updated_by='seed'",
            "UPDATE spaces SET created_by=?1 WHERE created_by='seed'",
            "UPDATE announcements SET author_id=?1 WHERE author_id='seed'",
            "UPDATE rules SET created_by=?1 WHERE created_by='seed'",
            "UPDATE db_rows SET created_by=?1 WHERE created_by='seed'",
        ] {
            let _ = conn.execute(sql, [&user.id]);
        }
    }
    let token = new_session(&conn, &user.id);
    audit(&conn, &user.id, "user.register", &user.email, role, "");
    Ok(Json(AuthResponse { token, user }))
}

pub async fn login(State(st): State<S>, Json(req): Json<LoginReq>) -> R<AuthResponse> {
    let conn = st.db();
    let email = req.email.trim().to_lowercase();
    let row: Option<(String, String)> = conn
        .query_row("SELECT id, password_hash FROM users WHERE email=?1 AND disabled=0", [&email], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    match row {
        Some((id, hash)) if !hash.is_empty() && verify_password(&req.password, &hash) => {
            let user = load_user(&conn, &id)?;
            if st.settings().sso_enforced && !user.is_admin() {
                return Err(forbidden("Your organization requires single sign-on"));
            }
            let token = new_session(&conn, &id);
            audit(&conn, &id, "user.login", &email, "password", "");
            Ok(Json(AuthResponse { token, user }))
        }
        _ => Err(AppError(axum::http::StatusCode::UNAUTHORIZED, "Incorrect email or password".into())),
    }
}

pub async fn logout(State(st): State<S>, a: Auth) -> R<serde_json::Value> {
    st.db().execute("DELETE FROM sessions WHERE token=?1", [&a.token])?;
    ok()
}

pub async fn me(a: Auth) -> R<User> {
    Ok(Json(a.user))
}

#[derive(Deserialize)]
pub struct MeUpdate {
    name: Option<String>,
    color: Option<String>,
    password: Option<String>,
}

pub async fn update_me(State(st): State<S>, a: Auth, Json(u): Json<MeUpdate>) -> R<User> {
    let conn = st.db();
    if let Some(n) = u.name.filter(|n| !n.trim().is_empty()) {
        conn.execute("UPDATE users SET name=?2 WHERE id=?1", params![a.user.id, n.trim()])?;
    }
    if let Some(c) = u.color {
        conn.execute("UPDATE users SET color=?2 WHERE id=?1", params![a.user.id, c])?;
    }
    if let Some(p) = u.password {
        if p.len() < 8 {
            return Err(bad("Password must be at least 8 characters"));
        }
        conn.execute("UPDATE users SET password_hash=?2 WHERE id=?1", params![a.user.id, hash_password(&p)])?;
        audit(&conn, &a.user.id, "user.password_change", &a.user.email, "", &a.ip);
    }
    Ok(Json(load_user(&conn, &a.user.id)?))
}

pub async fn directory(State(st): State<S>, _a: Auth) -> R<Vec<User>> {
    let conn = st.db();
    let mut stmt = conn.prepare(&format!("SELECT {USER_COLS} FROM users WHERE disabled=0 ORDER BY name"))?;
    let users = stmt.query_map([], user_row)?.filter_map(|x| x.ok()).collect();
    Ok(Json(users))
}

pub async fn notification_settings(State(st): State<S>, a: Auth) -> R<NotificationSettings> {
    let p = crate::mail::prefs(&st.db(), &a.user.id);
    Ok(Json(NotificationSettings { digest: p.digest, email_mentions: p.email_mentions, email_available: crate::mail::enabled(), email: a.user.email.clone() }))
}

pub async fn set_notification_settings(State(st): State<S>, a: Auth, Json(n): Json<NotificationSettings>) -> R<NotificationSettings> {
    let conn = st.db();
    crate::mail::set_prefs(&conn, &a.user.id, &crate::mail::Prefs { digest: n.digest.clone(), email_mentions: n.email_mentions })?;
    let p = crate::mail::prefs(&conn, &a.user.id);
    Ok(Json(NotificationSettings { digest: p.digest, email_mentions: p.email_mentions, email_available: crate::mail::enabled(), email: a.user.email.clone() }))
}
