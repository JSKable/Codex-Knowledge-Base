//! OAuth 2.1 authorization server for AI connectors (the MCP endpoint at `/mcp`).
//!
//! Claude (or any MCP client) discovers it from the protected-resource metadata, registers
//! itself (Dynamic Client Registration, or a Client ID Metadata Document: a client id that
//! is an https URL describing the client), sends the person here to sign in and approve,
//! then swaps the code for tokens using PKCE (S256 only). Access tokens last an hour and
//! only work at `/mcp`; refresh tokens last 30 days and rotate on every use. Tokens are
//! stored as SHA-256 hashes. People see and disconnect their connections in Settings.

use crate::{auth, common::*, db, S};
use axum::{
    extract::{Form, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use codex_core::{text::escape_html, User};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const SCOPES: [&str; 3] = ["codex:read", "codex:write", "offline_access"];
const ACCESS_TTL_MS: i64 = 3600 * 1000;
const REFRESH_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
const CODE_TTL_MS: i64 = 5 * 60 * 1000;

pub fn sha(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// The PKCE S256 challenge for a verifier.
pub fn s256(verifier: &str) -> String {
    b64url(&Sha256::digest(verifier.as_bytes()))
}

fn b64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        let k = c.len() + 1;
        for i in 0..k {
            out.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}

/// The server's public address: `CODEX_PUBLIC_URL` when set, otherwise the address the
/// request came in on (behind a proxy, set CODEX_PUBLIC_URL or CODEX_TRUST_PROXY).
pub fn base_url(st: &S, headers: &HeaderMap) -> String {
    let configured = st.cfg.public_url.trim_end_matches('/').to_string();
    if !configured.starts_with("http://localhost") {
        return configured;
    }
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).filter(|h| !h.is_empty());
    match host {
        Some(h) => {
            let proto = if st.cfg.trust_proxy { headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or("http") } else { "http" };
            let host = if st.cfg.trust_proxy { headers.get("x-forwarded-host").and_then(|v| v.to_str().ok()).unwrap_or(h) } else { h };
            format!("{proto}://{host}")
        }
        None => configured,
    }
}

pub fn mcp_url(st: &S, headers: &HeaderMap) -> String {
    format!("{}/mcp", base_url(st, headers))
}

fn no_store(v: Value, status: StatusCode) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store"), (header::PRAGMA, "no-cache")], Json(v)).into_response()
}

fn oauth_err(status: StatusCode, error: &str, desc: &str) -> Response {
    no_store(json!({ "error": error, "error_description": desc }), status)
}

// ------------------------------------------------------------------------- discovery

/// RFC 9728: what protects /mcp and where to get tokens.
pub async fn protected_resource(State(st): State<S>, headers: HeaderMap) -> Json<Value> {
    let base = base_url(&st, &headers);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": st.settings().org_name,
        "resource_documentation": format!("{base}/#/settings"),
    }))
}

/// RFC 8414 (also served as OpenID discovery for clients that only try that).
pub async fn authorization_server(State(st): State<S>, headers: HeaderMap) -> Json<Value> {
    let base = base_url(&st, &headers);
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": SCOPES,
        "client_id_metadata_document_supported": true,
    }))
}

// ------------------------------------------------------------------------- clients

fn redirect_ok(u: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(u) else { return false };
    if url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("localhost") | Some("127.0.0.1") | Some("[::1]")),
        _ => false,
    }
}

#[derive(Deserialize)]
pub struct Registration {
    #[serde(default)]
    redirect_uris: Vec<String>,
    #[serde(default)]
    client_name: String,
    #[serde(default)]
    client_uri: String,
}

/// RFC 7591 Dynamic Client Registration. Clients are public (PKCE, no secret).
pub async fn register(State(st): State<S>, Json(r): Json<Registration>) -> Response {
    if !st.settings().connectors_enabled {
        return oauth_err(StatusCode::FORBIDDEN, "access_denied", "AI connectors are turned off for this workspace");
    }
    if r.redirect_uris.is_empty() || r.redirect_uris.len() > 10 || !r.redirect_uris.iter().all(|u| u.len() < 2000 && redirect_ok(u)) {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "Redirect URIs must be https (or http on localhost)");
    }
    let id = format!("cdx_{}", &db::token()[..24]);
    let name: String = if r.client_name.trim().is_empty() { "AI assistant".into() } else { r.client_name.trim().chars().take(80).collect() };
    let conn = st.db();
    let res = conn.execute(
        "INSERT INTO oauth_clients (id, name, uri, redirect_uris, kind, created_at) VALUES (?1,?2,?3,?4,'dcr',?5)",
        params![id, name, r.client_uri.chars().take(300).collect::<String>(), serde_json::to_string(&r.redirect_uris).unwrap_or_default(), db::now()],
    );
    if res.is_err() {
        return oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Could not register the client");
    }
    no_store(
        json!({
            "client_id": id,
            "client_id_issued_at": db::now() / 1000,
            "client_name": name,
            "redirect_uris": r.redirect_uris,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        }),
        StatusCode::CREATED,
    )
}

struct Client {
    id: String,
    name: String,
    redirect_uris: Vec<String>,
}

/// A client id that is an https URL names a Client ID Metadata Document. Only public
/// hostnames are fetched (no IP literals, no localhost), without redirects, small and fast.
async fn fetch_cimd(st: &S, url: &str) -> Result<Client, String> {
    let u = reqwest::Url::parse(url).map_err(|_| "The client id isn't a valid URL")?;
    let host = u.host_str().unwrap_or("");
    if u.scheme() != "https" || u.path() == "/" || host.is_empty() || host == "localhost" || host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') || !host.contains('.') {
        return Err("The client's metadata address isn't allowed".into());
    }
    // the shared client follows redirects; this one must not
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(std::time::Duration::from_secs(5)).build().map_err(|e| e.to_string())?;
    let _ = st;
    let resp = http.get(url).header("accept", "application/json").send().await.map_err(|_| "Couldn't fetch the client's metadata")?;
    if !resp.status().is_success() {
        return Err(format!("The client's metadata answered {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|_| "Couldn't read the client's metadata")?;
    if bytes.len() > 16 * 1024 {
        return Err("The client's metadata is too large".into());
    }
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "The client's metadata isn't JSON")?;
    if v["client_id"].as_str() != Some(url) {
        return Err("The client's metadata names a different client id".into());
    }
    let redirect_uris: Vec<String> = v["redirect_uris"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).filter(|u| redirect_ok(u)).collect()).unwrap_or_default();
    if redirect_uris.is_empty() {
        return Err("The client's metadata lists no usable redirect URIs".into());
    }
    let name = v["client_name"].as_str().unwrap_or(host).chars().take(80).collect();
    Ok(Client { id: url.into(), name, redirect_uris })
}

async fn find_client(st: &S, id: &str) -> Result<Client, String> {
    if id.starts_with("https://") {
        // cache metadata documents for an hour
        let cached: Option<(String, String, i64)> = st
            .db()
            .query_row("SELECT name, redirect_uris, created_at FROM oauth_clients WHERE id=?1 AND kind='cimd'", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .ok()
            .flatten();
        if let Some((name, uris, at)) = cached {
            if db::now() - at < 3600 * 1000 {
                return Ok(Client { id: id.into(), name, redirect_uris: serde_json::from_str(&uris).unwrap_or_default() });
            }
        }
        let c = fetch_cimd(st, id).await?;
        let _ = st.db().execute(
            "INSERT OR REPLACE INTO oauth_clients (id, name, uri, redirect_uris, kind, created_at) VALUES (?1,?2,'',?3,'cimd',?4)",
            params![c.id, c.name, serde_json::to_string(&c.redirect_uris).unwrap_or_default(), db::now()],
        );
        return Ok(c);
    }
    st.db()
        .query_row("SELECT id, name, redirect_uris FROM oauth_clients WHERE id=?1 AND kind='dcr'", [id], |r| {
            Ok(Client { id: r.get(0)?, name: r.get(1)?, redirect_uris: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default() })
        })
        .optional()
        .ok()
        .flatten()
        .ok_or_else(|| "This app isn't registered with this Codex server. Remove the connector and add it again.".to_string())
}

// ------------------------------------------------------------------------- authorize

#[derive(Deserialize, Clone, Default)]
pub struct AuthorizeQ {
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    resource: String,
}

fn same_resource(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Requested scopes we know; nothing asked means read and write (Claude asks for what we
/// advertise anyway).
fn grant_scopes(asked: &str) -> String {
    let mut s: Vec<&str> = asked.split_whitespace().filter(|x| SCOPES.contains(x)).collect();
    if s.iter().all(|x| *x == "offline_access") {
        s.insert(0, "codex:write");
        s.insert(0, "codex:read");
    }
    s.dedup();
    s.join(" ")
}

fn redirect_with(uri: &str, pairs: &[(&str, &str)]) -> Response {
    let mut u = match reqwest::Url::parse(uri) {
        Ok(u) => u,
        Err(_) => return page("Can't continue", "<p>The app sent an invalid return address.</p>", StatusCode::BAD_REQUEST),
    };
    {
        let mut q = u.query_pairs_mut();
        for (k, v) in pairs {
            if !v.is_empty() {
                q.append_pair(k, v);
            }
        }
    }
    Redirect::to(u.as_str()).into_response()
}

/// Check everything that must be right before showing the page; errors that can't be sent
/// back to the app are shown here, the rest go back to it.
async fn validate(st: &S, headers: &HeaderMap, q: &AuthorizeQ) -> Result<Client, Response> {
    let client = find_client(st, &q.client_id).await.map_err(|e| page("Can't connect", &format!("<p>{}</p>", escape_html(&e)), StatusCode::BAD_REQUEST))?;
    if !client.redirect_uris.contains(&q.redirect_uri) {
        return Err(page("Can't connect", "<p>The app's return address doesn't match what it registered.</p>", StatusCode::BAD_REQUEST));
    }
    let back = |e: &str, d: &str| redirect_with(&q.redirect_uri, &[("error", e), ("error_description", d), ("state", &q.state), ("iss", &base_url(st, headers))]);
    if !st.settings().connectors_enabled {
        return Err(back("access_denied", "AI connectors are turned off for this workspace"));
    }
    if q.response_type != "code" {
        return Err(back("unsupported_response_type", "Only the authorization code flow is supported"));
    }
    if q.code_challenge_method != "S256" || q.code_challenge.len() < 43 {
        return Err(back("invalid_request", "PKCE with S256 is required"));
    }
    if !q.resource.is_empty() && !same_resource(&q.resource, &mcp_url(st, headers)) && !same_resource(&q.resource, &base_url(st, headers)) {
        return Err(back("invalid_target", "This server only issues tokens for its /mcp endpoint"));
    }
    Ok(client)
}

pub async fn authorize_page(State(st): State<S>, headers: HeaderMap, Query(q): Query<AuthorizeQ>) -> Response {
    let client = match validate(&st, &headers, &q).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    consent_page(&st, &client, &q, "")
}

fn hidden(q: &AuthorizeQ) -> String {
    [
        ("response_type", &q.response_type),
        ("client_id", &q.client_id),
        ("redirect_uri", &q.redirect_uri),
        ("code_challenge", &q.code_challenge),
        ("code_challenge_method", &q.code_challenge_method),
        ("state", &q.state),
        ("scope", &q.scope),
        ("resource", &q.resource),
    ]
    .iter()
    .map(|(k, v)| format!("<input type=\"hidden\" name=\"{k}\" value=\"{}\">", escape_html(v)))
    .collect()
}

fn consent_page(st: &S, client: &Client, q: &AuthorizeQ, error: &str) -> Response {
    let org = escape_html(&st.settings().org_name);
    let app = escape_html(&client.name);
    let scopes = grant_scopes(&q.scope);
    let can_write = scopes.contains("codex:write");
    let error = if error.is_empty() { String::new() } else { format!("<p class=\"err\" role=\"alert\">{}</p>", escape_html(error)) };
    let body = format!(
        r##"<p class="lead"><b>{app}</b> wants to use <b>{org}</b> as you.</p>
<ul class="perm">
  <li>Search and read the pages, databases and comments you can see</li>
  {write}
  <li>Nothing you can't already see or do — your access in Codex still applies</li>
</ul>
{error}
<form method="post" action="/oauth/authorize" id="f">
  {hidden}
  <input type="hidden" name="session_token" id="session_token">
  <div id="signed-in" hidden>
    <p>Signed in as <b id="who"></b>.</p>
    <button type="submit" name="decision" value="allow" class="primary">Allow</button>
    <button type="submit" name="decision" value="deny">Cancel</button>
    <p class="small"><a href="#" id="other">Use a different account</a></p>
  </div>
  <div id="sign-in">
    <label>Email<input name="email" type="email" autocomplete="username"></label>
    <label>Password<input name="password" type="password" autocomplete="current-password"></label>
    <details><summary>Signing in with single sign-on?</summary>
      <p class="small">Create a personal API token in Codex (Settings → API tokens) and paste it here instead of a password.</p>
      <label>API token<input name="api_token" autocomplete="off"></label>
    </details>
    <button type="submit" name="decision" value="allow" class="primary">Sign in and allow</button>
    <button type="submit" name="decision" value="deny">Cancel</button>
  </div>
</form>
<p class="small">You can disconnect {app} at any time in Codex under Settings → Connected apps.</p>
<script>
(async () => {{
  const t = localStorage.getItem('codex.token');
  if (!t) return;
  try {{
    const r = await fetch('/api/me', {{ headers: {{ Authorization: 'Bearer ' + t }} }});
    if (!r.ok) return;
    const me = await r.json();
    document.getElementById('who').textContent = me.name + ' (' + me.email + ')';
    document.getElementById('session_token').value = t;
    document.getElementById('signed-in').hidden = false;
    document.getElementById('sign-in').hidden = true;
    document.getElementById('other').onclick = (e) => {{ e.preventDefault(); document.getElementById('session_token').value = ''; document.getElementById('signed-in').hidden = true; document.getElementById('sign-in').hidden = false; }};
  }} catch (e) {{}}
}})();
</script>"##,
        write = if can_write { "<li>Create pages, add to pages, comment and add database rows for you</li>" } else { "" },
        hidden = hidden(q),
    );
    page(&format!("Connect {app} to {org}"), &body, StatusCode::OK)
}

fn page(title: &str, body: &str, status: StatusCode) -> Response {
    let html = format!(
        r##"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title>
<style>
:root {{ color-scheme: light dark; }}
body {{ font: 15px/1.5 -apple-system, "Segoe UI", Inter, sans-serif; margin: 0; background: #f4f4f8; color: #16161f; display: grid; place-items: center; min-height: 100vh; }}
@media (prefers-color-scheme: dark) {{ body {{ background: #0c0c10; color: #ececf1; }} main {{ background: #16161d !important; border-color: #2a2a35 !important; }} input {{ background: #1c1c25; color: inherit; border-color: #33333f !important; }} }}
main {{ width: min(440px, calc(100vw - 32px)); background: #fff; border: 1px solid #e3e3ea; border-radius: 16px; padding: 28px; box-sizing: border-box; }}
.logo {{ width: 40px; height: 40px; border-radius: 11px; background: linear-gradient(135deg,#6f4dff,#ec4899); color: #fff; font-weight: 800; display: grid; place-items: center; font-size: 20px; }}
h1 {{ font-size: 20px; margin: 14px 0 6px; }}
.perm {{ padding-left: 20px; }} .perm li {{ margin: 4px 0; }}
label {{ display: block; margin: 10px 0; font-weight: 600; font-size: 13px; }}
input:not([type=hidden]) {{ display: block; width: 100%; box-sizing: border-box; margin-top: 4px; padding: 10px 12px; font: inherit; border: 1px solid #d5d5de; border-radius: 10px; }}
button {{ font: inherit; font-weight: 650; padding: 10px 16px; border-radius: 10px; border: 1px solid #d5d5de; background: transparent; color: inherit; cursor: pointer; margin: 8px 6px 0 0; }}
button.primary {{ background: #6f4dff; border-color: #6f4dff; color: #fff; }}
:focus-visible {{ outline: 2px solid #6f4dff; outline-offset: 2px; }}
.err {{ color: #b91c1c; background: #fef2f2; border-radius: 10px; padding: 8px 12px; }}
.small {{ font-size: 13px; opacity: .8; }} details {{ margin: 8px 0; font-size: 14px; }}
</style></head><body><main><div class="logo">C</div><h1>{title}</h1>{body}</main></body></html>"##
    );
    (
        status,
        [(header::X_FRAME_OPTIONS, "DENY"), (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"), (header::CACHE_CONTROL, "no-store")],
        Html(html),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct Decision {
    #[serde(flatten)]
    q: AuthorizeQ,
    #[serde(default)]
    decision: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    api_token: String,
    #[serde(default)]
    session_token: String,
}

pub async fn authorize_submit(State(st): State<S>, headers: HeaderMap, Form(d): Form<Decision>) -> Response {
    let q = d.q.clone();
    let client = match validate(&st, &headers, &q).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let iss = base_url(&st, &headers);
    if d.decision != "allow" {
        return redirect_with(&q.redirect_uri, &[("error", "access_denied"), ("error_description", "You cancelled"), ("state", &q.state), ("iss", &iss)]);
    }
    // who is this?
    let user = {
        let conn = st.db();
        if !d.session_token.is_empty() {
            user_for_token(&conn, &d.session_token)
        } else if !d.api_token.trim().is_empty() {
            let t = d.api_token.trim();
            let ok: bool = conn.query_row("SELECT 1 FROM sessions WHERE token=?1 AND kind='api'", [t], |_| Ok(())).optional().ok().flatten().is_some();
            if ok {
                user_for_token(&conn, t)
            } else {
                None
            }
        } else {
            let email = d.email.trim().to_lowercase();
            let row: Option<(String, String)> = conn
                .query_row("SELECT id, password_hash FROM users WHERE email=?1 AND disabled=0", [&email], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .ok()
                .flatten();
            match row {
                Some((id, hash)) if !hash.is_empty() && auth::verify_password(&d.password, &hash) => {
                    let u = load_user(&conn, &id).ok();
                    if st.settings().sso_enforced && !u.as_ref().is_some_and(|u| u.is_admin()) {
                        drop(conn);
                        return consent_page(&st, &client, &q, "Your organization signs in with single sign-on: paste a personal API token instead.");
                    }
                    u
                }
                _ => None,
            }
        }
    };
    let Some(user) = user.filter(|u| !u.disabled) else {
        return consent_page(&st, &client, &q, "That didn't work. Check your email and password (or token) and try again.");
    };
    let code = db::token();
    let resource = mcp_url(&st, &headers);
    let scope = grant_scopes(&q.scope);
    {
        let conn = st.db();
        let _ = conn.execute(
            "INSERT INTO oauth_codes (code_hash, client_id, user_id, redirect_uri, challenge, scope, resource, expires_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![sha(&code), client.id, user.id, q.redirect_uri, q.code_challenge, scope, resource, db::now() + CODE_TTL_MS],
        );
        audit(&conn, &user.id, "connector.authorize", &client.id, &format!("{} · {scope}", client.name), "");
    }
    redirect_with(&q.redirect_uri, &[("code", &code), ("state", &q.state), ("iss", &iss)])
}

// ------------------------------------------------------------------------- token

#[derive(Deserialize)]
pub struct TokenReq {
    #[serde(default)]
    grant_type: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    code_verifier: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    resource: String,
}

fn issue(conn: &rusqlite::Connection, row_id: Option<&str>, client_id: &str, client_name: &str, user_id: &str, scope: &str, resource: &str) -> Response {
    let (access, refresh) = (db::token(), db::token());
    let now = db::now();
    let res = match row_id {
        // refresh: rotate both tokens on the same connection
        Some(id) => conn.execute(
            "UPDATE oauth_tokens SET access_hash=?2, refresh_hash=?3, access_expires=?4, refresh_expires=?5 WHERE id=?1",
            params![id, sha(&access), sha(&refresh), now + ACCESS_TTL_MS, now + REFRESH_TTL_MS],
        ),
        None => conn.execute(
            "INSERT INTO oauth_tokens (id, access_hash, refresh_hash, client_id, client_name, user_id, scope, resource, access_expires, refresh_expires, created_at, last_used_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,0)",
            params![db::uid(), sha(&access), sha(&refresh), client_id, client_name, user_id, scope, resource, now + ACCESS_TTL_MS, now + REFRESH_TTL_MS, now],
        ),
    };
    if res.is_err() {
        return oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Could not issue tokens");
    }
    no_store(
        json!({ "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_TTL_MS / 1000, "refresh_token": refresh, "scope": scope }),
        StatusCode::OK,
    )
}

pub async fn token(State(st): State<S>, headers: HeaderMap, Form(t): Form<TokenReq>) -> Response {
    if !st.settings().connectors_enabled {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "AI connectors are turned off for this workspace");
    }
    let mcp = mcp_url(&st, &headers);
    if !t.resource.is_empty() && !same_resource(&t.resource, &mcp) && !same_resource(&t.resource, &base_url(&st, &headers)) {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_target", "This server only issues tokens for its /mcp endpoint");
    }
    let conn = st.db();
    match t.grant_type.as_str() {
        "authorization_code" => {
            let row: Option<(String, String, String, String, String, String, i64)> = conn
                .query_row(
                    "SELECT client_id, user_id, redirect_uri, challenge, scope, resource, expires_at FROM oauth_codes WHERE code_hash=?1",
                    [sha(&t.code)],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional()
                .ok()
                .flatten();
            // codes work once, whatever happens next
            let _ = conn.execute("DELETE FROM oauth_codes WHERE code_hash=?1 OR expires_at<?2", params![sha(&t.code), db::now()]);
            let Some((client_id, user_id, redirect_uri, challenge, scope, resource, expires)) = row else {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "The code is invalid or was already used");
            };
            if expires < db::now() {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "The code has expired");
            }
            if client_id != t.client_id || redirect_uri != t.redirect_uri {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "The code was issued to a different client or redirect URI");
            }
            if t.code_verifier.len() < 43 || s256(&t.code_verifier) != challenge {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "PKCE verification failed");
            }
            let name: String = conn.query_row("SELECT name FROM oauth_clients WHERE id=?1", [&client_id], |r| r.get(0)).unwrap_or_else(|_| "AI assistant".into());
            issue(&conn, None, &client_id, &name, &user_id, &scope, &resource)
        }
        "refresh_token" => {
            let row: Option<(String, String, String, String, String, String, i64)> = conn
                .query_row(
                    "SELECT id, client_id, client_name, user_id, scope, resource, refresh_expires FROM oauth_tokens WHERE refresh_hash=?1",
                    [sha(&t.refresh_token)],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional()
                .ok()
                .flatten();
            let Some((id, client_id, name, user_id, scope, resource, expires)) = row else {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "The refresh token is invalid; sign in again");
            };
            if expires < db::now() || (!t.client_id.is_empty() && t.client_id != client_id) {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "The refresh token has expired; sign in again");
            }
            if load_user(&conn, &user_id).map(|u| u.disabled).unwrap_or(true) {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "This account is deactivated");
            }
            issue(&conn, Some(&id), &client_id, &name, &user_id, &scope, &resource)
        }
        _ => oauth_err(StatusCode::BAD_REQUEST, "unsupported_grant_type", "Use authorization_code or refresh_token"),
    }
}

#[derive(Deserialize)]
pub struct RevokeReq {
    #[serde(default)]
    token: String,
}

/// RFC 7009: always 200, whether or not the token existed.
pub async fn revoke(State(st): State<S>, Form(r): Form<RevokeReq>) -> Response {
    let h = sha(&r.token);
    let _ = st.db().execute("DELETE FROM oauth_tokens WHERE access_hash=?1 OR refresh_hash=?1", [h]);
    StatusCode::OK.into_response()
}

// ------------------------------------------------------------------------- tokens at /mcp

/// Who a bearer token at /mcp belongs to, and what it may do: an OAuth access token issued
/// for this endpoint, or a personal API token (full access as its owner).
pub enum McpAuth {
    Ok { user: User, write: bool },
    Expired,
    Missing,
}

pub fn mcp_auth(st: &S, headers: &HeaderMap) -> McpAuth {
    let Some(tok) = headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer "))).map(str::trim) else {
        return McpAuth::Missing;
    };
    let conn = st.db();
    let row: Option<(String, String, String, String, i64)> = conn
        .query_row("SELECT id, user_id, scope, resource, access_expires FROM oauth_tokens WHERE access_hash=?1", [sha(tok)], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()
        .ok()
        .flatten();
    if let Some((id, user_id, scope, resource, expires)) = row {
        if expires < db::now() || !same_resource(&resource, &mcp_url(st, headers)) {
            return McpAuth::Expired;
        }
        let _ = conn.execute("UPDATE oauth_tokens SET last_used_at=?2 WHERE id=?1", params![id, db::now()]);
        return match load_user(&conn, &user_id) {
            Ok(u) if !u.disabled => McpAuth::Ok { user: u, write: scope.split(' ').any(|s| s == "codex:write") },
            _ => McpAuth::Expired,
        };
    }
    let is_api: bool = conn.query_row("SELECT 1 FROM sessions WHERE token=?1 AND kind='api'", [tok], |_| Ok(())).optional().ok().flatten().is_some();
    match is_api.then(|| user_for_token(&conn, tok)).flatten() {
        Some(u) => McpAuth::Ok { user: u, write: true },
        None => McpAuth::Expired,
    }
}

// ------------------------------------------------------------------------- your connections

pub async fn my_connections(State(st): State<S>, a: Auth) -> R<Vec<Value>> {
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT id, client_name, scope, created_at, last_used_at, refresh_expires FROM oauth_tokens WHERE user_id=?1 ORDER BY created_at DESC")?;
    let rows = stmt
        .query_map([&a.user.id], |r| {
            Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "scope": r.get::<_, String>(2)?, "created_at": r.get::<_, i64>(3)?, "last_used_at": r.get::<_, i64>(4)?, "expires_at": r.get::<_, i64>(5)? }))
        })?
        .flatten()
        .collect();
    Ok(Json(rows))
}

pub async fn disconnect(State(st): State<S>, a: Auth, Path(id): Path<String>) -> R<Value> {
    let conn = st.db();
    let name: Option<String> = conn.query_row("SELECT client_name FROM oauth_tokens WHERE id=?1 AND user_id=?2", params![id, a.user.id], |r| r.get(0)).optional()?;
    let Some(name) = name else { return Err(not_found()) };
    conn.execute("DELETE FROM oauth_tokens WHERE id=?1", [&id])?;
    audit(&conn, &a.user.id, "connector.disconnect", &id, &name, &a.ip);
    ok()
}

/// The address to paste into Claude, for the Settings page.
pub async fn connector_info(State(st): State<S>, headers: HeaderMap, _a: Auth) -> Json<Value> {
    Json(json!({ "url": mcp_url(&st, &headers), "enabled": st.settings().connectors_enabled }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_s256_matches_the_rfc_example() {
        // RFC 7636 appendix B
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(b64url(&Sha256::digest(v.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn only_https_or_local_redirects() {
        assert!(redirect_ok("https://claude.ai/api/mcp/auth_callback"));
        assert!(redirect_ok("http://localhost:6274/callback"));
        assert!(!redirect_ok("http://evil.example/cb"));
        assert!(!redirect_ok("javascript:alert(1)"));
        assert!(!redirect_ok("https://claude.ai/cb#frag"));
    }

    #[test]
    fn scopes_default_to_read_and_write() {
        assert_eq!(grant_scopes(""), "codex:read codex:write");
        assert_eq!(grant_scopes("offline_access"), "codex:read codex:write offline_access");
        assert_eq!(grant_scopes("codex:read evil"), "codex:read");
    }
}
