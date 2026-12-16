//! Codex server: REST + WebSocket API over SQLite. Embeddable (desktop/mobile) or standalone.

pub mod ai;
pub mod api_admin;
pub mod api_ai;
pub mod api_comments;
pub mod api_db;
pub mod api_home;
pub mod api_media;
pub mod api_pages;
pub mod api_spaces;
pub mod auth;
pub mod automation;
pub mod backup;
pub mod import;
pub mod mail;
pub mod mcp;
pub mod oauth;
pub mod common;
pub mod db;
pub mod realtime;
pub mod scim;
pub mod search;
pub mod seed;
pub mod sso;
pub mod templates;

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Router,
};
use codex_core::OrgSettings;
use rusqlite::Connection;
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
};
use tower_http::cors::{Any, CorsLayer};

#[derive(Clone, Debug)]
pub struct Config {
    pub data_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub bind: SocketAddr,
    pub public_url: String,
    pub anthropic_key: Option<String>,
    pub ai_model: String,
    pub trust_proxy: bool,
    pub seed_demo: bool,
}

impl Config {
    /// Claude model used for AI features when an API key is configured.
    pub fn default_ai_model() -> String {
        "claude-opus-5-5".into()
    }

    /// A private server for tests (unit and integration), storing its data in `data_dir`:
    /// no demo content, no AI key.
    pub fn for_tests(data_dir: PathBuf) -> Self {
        Config {
            data_dir,
            web_dir: None,
            bind: "127.0.0.1:0".parse().unwrap(),
            public_url: "http://localhost".into(),
            anthropic_key: None,
            ai_model: Self::default_ai_model(),
            trust_proxy: false,
            seed_demo: false,
        }
    }

    pub fn from_env() -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let bind: SocketAddr = env("CODEX_BIND")
            .or_else(|| env("PORT").map(|p| format!("0.0.0.0:{p}")))
            .unwrap_or_else(|| "0.0.0.0:8080".into())
            .parse()
            .expect("invalid CODEX_BIND");
        Config {
            data_dir: env("CODEX_DATA_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("data")),
            web_dir: env("CODEX_WEB_DIR").map(PathBuf::from).or_else(|| {
                let p = PathBuf::from("crates/codex-web/dist");
                p.exists().then_some(p)
            }),
            public_url: env("CODEX_PUBLIC_URL").unwrap_or_else(|| format!("http://localhost:{}", bind.port())),
            bind,
            anthropic_key: env("ANTHROPIC_API_KEY"),
            ai_model: env("CODEX_AI_MODEL").unwrap_or_else(Self::default_ai_model),
            trust_proxy: env("CODEX_TRUST_PROXY").is_some(),
            seed_demo: env("CODEX_NO_SEED").is_none(),
        }
    }
}

pub struct AppState {
    pub db: Mutex<Connection>,
    pub cfg: Config,
    pub rooms: Mutex<HashMap<String, realtime::Room>>,
    pub settings: RwLock<OrgSettings>,
    pub http: reqwest::Client,
}

pub type S = Arc<AppState>;

impl AppState {
    pub fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn settings(&self) -> OrgSettings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }
}

pub fn build_state(cfg: Config) -> anyhow_lite::Result<S> {
    std::fs::create_dir_all(&cfg.data_dir)?;
    let conn = db::open(&cfg.data_dir.join("codex.db"))?;
    if cfg.seed_demo {
        seed::seed_if_empty(&conn)?;
    }
    templates::ensure_settings(&conn);
    import::jobs::recover(&conn);
    let settings = api_admin::load_settings(&conn);
    let http = reqwest::Client::builder()
        .user_agent("Codex/0.1 (+link-preview)")
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    Ok(Arc::new(AppState {
        db: Mutex::new(conn),
        cfg,
        rooms: Mutex::new(HashMap::new()),
        settings: RwLock::new(settings),
        http,
    }))
}

pub fn router(state: S) -> Router {
    use api_admin as ad;
    use api_comments as cm;
    use api_db as dbx;
    use api_home as hm;
    use api_pages as pg;
    use api_spaces as sp;

    let api = Router::new()
        // identity
        .route("/api/info", get(auth::info))
        .route("/api/auth/register", post(auth::register))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/sso/start", get(sso::start))
        .route("/api/auth/sso/callback", get(sso::callback))
        .route("/api/me", get(auth::me).put(auth::update_me))
        .route("/api/me/notifications", get(auth::notification_settings).put(auth::set_notification_settings))
        .route("/api/users", get(auth::directory))
        // spaces
        .route("/api/spaces", get(sp::list).post(sp::create))
        .route("/api/spaces/{id}", get(sp::get_one).put(sp::update).delete(sp::remove))
        .route("/api/spaces/{id}/tree", get(sp::tree))
        .route("/api/spaces/{id}/members", get(sp::members).put(sp::set_member))
        // pages
        .route("/api/templates", get(pg::templates))
        .route("/api/templates/{id}/preview", get(pg::template_preview))
        .route("/api/labels", get(pg::all_labels))
        .route("/api/pages", post(pg::create))
        .route("/api/pages/{id}", get(pg::get_page).put(pg::update_meta).delete(pg::delete_page))
        .route("/api/pages/{id}/blocks", post(pg::upsert_blocks))
        .route("/api/pages/{id}/move", post(pg::move_page))
        .route("/api/pages/{id}/archive", post(pg::archive))
        .route("/api/pages/{id}/restore", post(pg::unarchive))
        .route("/api/pages/{id}/convert", post(pg::convert))
        .route("/api/pages/{id}/publish", post(pg::publish))
        .route("/api/pages/{id}/star", post(pg::star))
        .route("/api/pages/{id}/watch", post(pg::watch))
        .route("/api/pages/{id}/request-access", post(pg::request_access))
        .route("/api/pages/{id}/access-requests", get(pg::access_requests))
        .route("/api/pages/{id}/access-requests/{rid}", post(pg::decide_access))
        .route("/api/pages/{id}/view", post(pg::record_view))
        .route("/api/pages/{id}/stats", get(pg::stats))
        .route("/api/pages/{id}/versions", get(pg::versions))
        .route("/api/pages/{id}/versions/{v}", get(pg::version_blocks))
        .route("/api/pages/{id}/versions/{v}/restore", post(pg::restore_version))
        .route("/api/pages/{id}/diff", get(pg::diff))
        .route("/api/pages/{id}/restrictions", get(pg::restrictions).put(pg::set_restrictions))
        .route("/api/pages/{id}/shares", get(pg::shares).post(pg::create_share))
        .route("/api/pages/{id}/elevate", post(pg::elevate))
        .route("/api/pages/{id}/elements", get(pg::elements))
        .route("/api/pages/{id}/elements/{eid}/task", post(dbx::sticky_to_task))
        .route("/api/pages/{id}/tasks", get(hm::page_tasks))
        .route("/api/share/{token}", delete(pg::delete_share))
        .route("/api/public/{token}", get(pg::public_page))
        // comments
        .route("/api/pages/{id}/comments", get(cm::list).post(cm::create))
        .route("/api/comments/{id}", put(cm::update).delete(cm::remove))
        .route("/api/comments/{id}/react", post(cm::react))
        // databases
        .route("/api/databases", get(dbx::list_databases))
        .route("/api/db/{id}", get(dbx::get_db))
        .route("/api/db/{id}/props", post(dbx::add_prop))
        .route("/api/db/{id}/props/{pid}", put(dbx::update_prop).delete(dbx::delete_prop))
        .route("/api/db/{id}/rows", post(dbx::add_row))
        .route("/api/db/{id}/rows/bulk", post(dbx::bulk_rows))
        .route("/api/db/{id}/import-csv", post(dbx::import_csv))
        .route("/api/db/{id}/rows/{rid}", put(dbx::update_row).delete(dbx::delete_row))
        .route("/api/db/{id}/rows/{rid}/summarize", post(dbx::summarize_row))
        // public read API
        .route("/api/v1/databases/{id}", get(dbx::v1_db))
        .route("/api/v1/databases/{id}/rows", get(dbx::v1_rows))
        .route("/api/v1/pages/{id}", get(pg::v1_page))
        // media
        .route("/api/media", post(api_media::upload).get(api_media::list))
        .route("/api/media/{id}", get(api_media::fetch))
        // import from other platforms
        .route("/api/import/sources", get(import::sources))
        .route("/api/import/jobs", get(import::job_list))
        .route("/api/import/jobs/{id}", get(import::job_status))
        .route("/api/import/jobs/{id}/resume", post(import::job_resume))
        .route("/api/import/{source}", post(import::run))
        .route("/api/import/{source}/items", post(import::remote_list))
        .route("/api/import/{source}/fetch", post(import::remote_run))
        // discovery
        .route("/api/search", get(search::search))
        .route("/api/home", get(hm::home))
        .route("/api/portal", get(hm::portal))
        .route("/api/announcements", get(hm::announcements).post(hm::create_announcement))
        .route("/api/announcements/{id}", delete(hm::delete_announcement))
        .route("/api/notifications", get(hm::notifications))
        .route("/api/notifications/read", post(hm::mark_read))
        .route("/api/favorites", get(hm::favorites))
        .route("/api/analytics", get(hm::analytics))
        .route("/api/unfurl", get(hm::unfurl))
        .route("/api/tasks", post(hm::create_task))
        .route("/api/integrations", get(hm::integrations).post(hm::add_integration))
        .route("/api/integrations/{id}", delete(hm::delete_integration))
        // AI
        .route("/api/ai", post(api_ai::run))
        .route("/api/ai/stream", post(api_ai::stream))
        .route("/api/ai/feedback", post(api_ai::feedback))
        .route("/api/admin/ai-feedback", get(api_ai::feedback_summary))
        .route("/api/glossary", get(api_ai::glossary).post(api_ai::add_term))
        .route("/api/glossary/{id}", delete(api_ai::delete_term))
        // automation
        .route("/api/rules", get(automation::list).post(automation::create))
        .route("/api/rules/parse", post(automation::parse))
        .route("/api/rules/runs", get(automation::runs))
        .route("/api/rules/{id}", put(automation::update).delete(automation::remove))
        .route("/api/rules/{id}/run", post(automation::run_now))
        // admin
        .route("/api/admin/users", get(ad::users).post(ad::create_user))
        .route("/api/admin/users/{id}", put(ad::update_user))
        .route("/api/admin/users/{id}/reset-password", post(ad::reset_password))
        .route("/api/admin/settings", get(ad::get_settings).put(ad::put_settings))
        .route("/api/admin/audit", get(ad::audit_list))
        .route("/api/admin/audit/actions", get(ad::audit_actions))
        .route("/api/admin/sample-content", get(ad::sample_content).delete(ad::remove_sample_content))
        .route("/api/admin/audit/verify", get(ad::verify_audit))
        .route("/api/admin/elevations", get(ad::elevations))
        .route("/api/admin/scim-token", post(ad::scim_token))
        .route("/api/admin/backups", get(backup::list_backups).post(backup::create_backup))
        .route("/api/admin/backups/full", get(backup::full_backup))
        .route("/api/admin/backups/{name}", get(backup::download_backup))
        .route("/api/tokens", get(ad::tokens).post(ad::create_token))
        .route("/api/tokens/{token}", delete(ad::delete_token))
        // SCIM 2.0
        .route("/scim/v2/ServiceProviderConfig", get(scim::config))
        .route("/scim/v2/Users", get(scim::list).post(scim::create))
        .route("/scim/v2/Users/{id}", get(scim::get_one).put(scim::replace).patch(scim::patch).delete(scim::remove))
        // realtime
        .route("/ws/{page_id}", get(realtime::ws_handler))
        .route("/healthz", get(|| async { "ok" }))
        // AI connectors: MCP at /mcp, protected by Codex's own OAuth authorization server
        .route("/mcp", post(mcp::handle).get(mcp::get_not_allowed).delete(mcp::get_not_allowed))
        .route("/.well-known/oauth-protected-resource", get(oauth::protected_resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(oauth::protected_resource))
        .route("/.well-known/oauth-authorization-server", get(oauth::authorization_server))
        .route("/.well-known/openid-configuration", get(oauth::authorization_server))
        .route("/oauth/register", post(oauth::register))
        .route("/oauth/authorize", get(oauth::authorize_page).post(oauth::authorize_submit))
        .route("/oauth/token", post(oauth::token))
        .route("/oauth/revoke", post(oauth::revoke))
        .route("/api/me/connections", get(oauth::my_connections))
        .route("/api/me/connections/{id}", axum::routing::delete(oauth::disconnect))
        .route("/api/me/connector", get(oauth::connector_info));

    let app = api.fallback(static_files).with_state(state.clone());

    app.layer(middleware::from_fn_with_state(state, ip_allowlist))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]),
        )
        // streamed AI answers must not be compressed: gzip buffers them (and cut them short)
        .layer(tower_http::compression::CompressionLayer::new().compress_when({
            use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
            DefaultPredicate::new().and(NotForContentType::const_new("application/x-ndjson"))
        }))
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024))
        // A bug that panics inside a handler answers that one request with a 500 and a log
        // line, instead of dropping the connection with no response.
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(panic_response))
}

fn panic_response(err: Box<dyn std::any::Any + Send + 'static>) -> Response {
    let msg = err
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| err.downcast_ref::<&str>().copied())
        .unwrap_or("unknown panic");
    tracing::error!("request handler panicked: {msg}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(serde_json::json!({ "error": "Something went wrong on the server. Please try again." })),
    )
        .into_response()
}

/// Network-level IP allowlisting (CIDR or exact IPs). Loopback is always allowed so an
/// admin can never lock themselves out of a local instance.
async fn ip_allowlist(State(st): State<S>, req: Request, next: Next) -> Response {
    let list = st.settings().ip_allowlist;
    if !list.is_empty() {
        let ip = common::client_ip(&st, req.headers(), req.extensions().get::<ConnectInfo<SocketAddr>>());
        if !common::ip_allowed(&ip, &list) {
            return (StatusCode::FORBIDDEN, format!("Access from {ip} is not permitted by the IP allowlist")).into_response();
        }
    }
    next.run(req).await
}

#[cfg(feature = "embed-web")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../codex-web/dist"]
struct WebAssets;

async fn static_files(State(st): State<S>, req: Request) -> Response {
    let path = req.uri().path().trim_start_matches('/').to_string();
    if path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let path = if path.is_empty() { "index.html".to_string() } else { path };
    #[cfg(feature = "embed-web")]
    {
        let file = WebAssets::get(&path).or_else(|| WebAssets::get("index.html"));
        if let Some(f) = file {
            let mime = mime_guess::from_path(if WebAssets::get(&path).is_some() { &path } else { "index.html" })
                .first_or_octet_stream();
            return ([(header::CONTENT_TYPE, mime.to_string())], f.data.into_owned()).into_response();
        }
    }
    if let Some(dir) = &st.cfg.web_dir {
        let safe = !path.contains("..");
        let mut p = dir.join(&path);
        if !safe || !p.is_file() {
            p = dir.join("index.html");
        }
        if let Ok(bytes) = tokio::fs::read(&p).await {
            let mime = mime_guess::from_path(&p).first_or_octet_stream();
            return ([(header::CONTENT_TYPE, mime.to_string())], bytes).into_response();
        }
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html")],
        "<h1>Codex API is running</h1><p>Build the web client with <code>trunk build</code> in crates/codex-web.</p>",
    )
        .into_response()
}

/// Start serving; returns the bound address. Used by both the CLI binary and the desktop shell.
pub async fn spawn(cfg: Config) -> anyhow_lite::Result<SocketAddr> {
    let state = build_state(cfg.clone())?;
    automation::start_scheduler(state.clone());
    backup::start_scheduler(state.clone());
    mail::start_digests(state.clone());
    let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
    let addr = listener.local_addr()?;
    let app = router(state);
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await {
            tracing::error!("server error: {e}");
        }
    });
    Ok(addr)
}

/// Minimal boxed-error result so the crate does not need `anyhow`.
pub mod anyhow_lite {
    pub type Error = Box<dyn std::error::Error + Send + Sync + 'static>;
    pub type Result<T> = std::result::Result<T, Error>;
}
