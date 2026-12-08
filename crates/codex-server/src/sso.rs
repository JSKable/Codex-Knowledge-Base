//! Enterprise single sign-on via OpenID Connect (authorization-code flow) with just-in-time
//! provisioning. Works with Okta, Entra ID, Google Workspace, Auth0, Keycloak, …

use crate::{auth, common::*, db, S};
use axum::{
    extract::{Query, State},
    response::{IntoResponse, Redirect, Response},
};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::Value;

async fn discovery(st: &S, issuer: &str) -> Result<Value, AppError> {
    let url = format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'));
    st.http.get(url).send().await.map_err(|e| bad(e.to_string()))?.json().await.map_err(|e| bad(e.to_string()))
}

fn redirect_uri(st: &S) -> String {
    format!("{}/api/auth/sso/callback", st.cfg.public_url.trim_end_matches('/'))
}

pub async fn start(State(st): State<S>) -> Result<Response, AppError> {
    let s = st.settings();
    if s.oidc_issuer.is_empty() || s.oidc_client_id.is_empty() {
        return Err(bad("SSO is not configured"));
    }
    let d = discovery(&st, &s.oidc_issuer).await?;
    let ep = d["authorization_endpoint"].as_str().ok_or_else(|| bad("Issuer has no authorization endpoint"))?;
    let state = db::token();
    {
        let conn = st.db();
        conn.execute("DELETE FROM oidc_states WHERE created_at<?1", [db::now() - 600_000])?;
        conn.execute("INSERT INTO oidc_states(state,created_at) VALUES(?1,?2)", params![state, db::now()])?;
    }
    let url = reqwest::Url::parse_with_params(
        ep,
        &[
            ("response_type", "code"),
            ("client_id", s.oidc_client_id.as_str()),
            ("redirect_uri", redirect_uri(&st).as_str()),
            ("scope", "openid email profile"),
            ("state", state.as_str()),
        ],
    )
    .map_err(|e| bad(e.to_string()))?;
    Ok(Redirect::to(url.as_str()).into_response())
}

#[derive(Deserialize)]
pub struct CallbackQ {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub async fn callback(State(st): State<S>, Query(q): Query<CallbackQ>) -> Result<Response, AppError> {
    if let Some(e) = q.error {
        return Ok(Redirect::to(&format!("/#/login?error={}", urlenc(&e))).into_response());
    }
    let (code, state) = (q.code.ok_or_else(|| bad("missing code"))?, q.state.ok_or_else(|| bad("missing state"))?);
    {
        let conn = st.db();
        let found = conn.query_row("SELECT 1 FROM oidc_states WHERE state=?1", [&state], |_| Ok(())).optional()?;
        conn.execute("DELETE FROM oidc_states WHERE state=?1", [&state])?;
        if found.is_none() {
            return Err(bad("Login session expired, try again"));
        }
    }
    let s = st.settings();
    let d = discovery(&st, &s.oidc_issuer).await?;
    let token_ep = d["token_endpoint"].as_str().ok_or_else(|| bad("no token endpoint"))?;
    let tok: Value = st
        .http
        .post(token_ep)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri(&st).as_str()),
            ("client_id", s.oidc_client_id.as_str()),
            ("client_secret", s.oidc_client_secret.as_str()),
        ])
        .send()
        .await
        .map_err(|e| bad(e.to_string()))?
        .json()
        .await
        .map_err(|e| bad(e.to_string()))?;
    let access = tok["access_token"].as_str().ok_or_else(|| bad("Identity provider returned no access token"))?;
    let ui_ep = d["userinfo_endpoint"].as_str().ok_or_else(|| bad("no userinfo endpoint"))?;
    let info: Value = st.http.get(ui_ep).bearer_auth(access).send().await.map_err(|e| bad(e.to_string()))?.json().await.map_err(|e| bad(e.to_string()))?;
    let email = info["email"].as_str().ok_or_else(|| bad("Identity provider did not share an email"))?.to_lowercase();
    let name = info["name"].as_str().unwrap_or(&email).to_string();
    let conn = st.db();
    let existing: Option<(String, i64)> = conn.query_row("SELECT id, disabled FROM users WHERE email=?1", [&email], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let uid = match existing {
        Some((_, 1)) => return Ok(Redirect::to("/#/login?error=account%20deactivated").into_response()),
        Some((id, _)) => id,
        None => auth::create_user(&conn, &email, &name, None, "member")?.id,
    };
    let token = auth::new_session(&conn, &uid);
    audit(&conn, &uid, "user.login", &email, "sso", "");
    Ok(Redirect::to(&format!("/#/sso?token={token}")).into_response())
}

fn urlenc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
