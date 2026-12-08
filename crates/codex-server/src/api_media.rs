//! Media uploads (video messages, images, attachments) stored per data-residency region.

use crate::{common::*, db, S};
use axum::{
    body::Bytes,
    extract::{Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use codex_core::*;
use rusqlite::params;
use serde::Deserialize;
use tower::ServiceExt;

#[derive(Deserialize)]
pub struct UploadQ {
    name: Option<String>,
    mime: Option<String>,
    space: Option<String>,
}

pub async fn upload(State(st): State<S>, a: Auth, Query(q): Query<UploadQ>, body: Bytes) -> R<Media> {
    if body.is_empty() {
        return Err(bad("Empty upload"));
    }
    let settings = st.settings();
    let region = {
        let conn = st.db();
        q.space
            .as_ref()
            .and_then(|s| conn.query_row("SELECT region FROM spaces WHERE id=?1", [s], |r| r.get::<_, String>(0)).ok())
            .unwrap_or(settings.default_region.clone())
    };
    let id = db::uid();
    let name: String = q.name.unwrap_or_else(|| "upload".into()).chars().filter(|c| !matches!(c, '/' | '\\' | '\0')).take(120).collect();
    let mime = q.mime.unwrap_or_else(|| mime_guess::from_path(&name).first_or_octet_stream().to_string());
    // region partitioned storage: data/regions/<region>/media/<id>
    let dir = st.cfg.data_dir.join("regions").join(&region).join("media");
    tokio::fs::create_dir_all(&dir).await.map_err(|e| bad(e.to_string()))?;
    let path = dir.join(&id);
    tokio::fs::write(&path, &body).await.map_err(|e| bad(e.to_string()))?;
    let now = db::now();
    let conn = st.db();
    conn.execute(
        "INSERT INTO media(id,name,mime,size,path,region,uploaded_by,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, name, mime, body.len() as i64, path.to_string_lossy(), region, a.user.id, now],
    )?;
    Ok(Json(Media { id, name, mime, size: body.len() as i64, region, created_at: now }))
}

pub async fn list(State(st): State<S>, a: Auth) -> R<Vec<Media>> {
    let conn = st.db();
    let mut stmt = conn.prepare("SELECT id,name,mime,size,region,created_at FROM media WHERE uploaded_by=?1 ORDER BY created_at DESC LIMIT 100")?;
    let rows = stmt
        .query_map([&a.user.id], |r| Ok(Media { id: r.get(0)?, name: r.get(1)?, mime: r.get(2)?, size: r.get(3)?, region: r.get(4)?, created_at: r.get(5)? }))?
        .flatten()
        .collect();
    Ok(Json(rows))
}

/// Serve a media file. Media ids are unguessable; access requires a session token
/// (`?token=` works for <video>/<img>) or a live public share token (`?share=`).
pub async fn fetch(State(st): State<S>, Path(id): Path<String>, req: Request) -> Response {
    let query = req.uri().query().unwrap_or("").to_string();
    let param = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(&format!("{k}=")).map(|v| v.to_string()));
    let (path, mime, name) = {
        let conn = st.db();
        let authed = param("token").and_then(|t| user_for_token(&conn, &t)).is_some()
            || req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .and_then(|t| user_for_token(&conn, t))
                .is_some()
            || param("share")
                .map(|s| {
                    conn.query_row(
                        "SELECT 1 FROM share_links WHERE token=?1 AND (expires_at=0 OR expires_at>?2)",
                        params![s, db::now()],
                        |_| Ok(()),
                    )
                    .is_ok()
                })
                .unwrap_or(false);
        if !authed {
            return (StatusCode::UNAUTHORIZED, "Sign in required").into_response();
        }
        match conn.query_row("SELECT path, mime, name FROM media WHERE id=?1", [&id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))) {
            Ok(x) => x,
            Err(_) => return (StatusCode::NOT_FOUND, "Not found").into_response(),
        }
    };
    match tower_http::services::ServeFile::new_with_mime(&path, &mime.parse().unwrap_or(mime_guess::mime::APPLICATION_OCTET_STREAM))
        .oneshot(req)
        .await
    {
        Ok(mut res) => {
            let disp = format!("inline; filename=\"{}\"", name.replace('"', ""));
            if let Ok(v) = HeaderValue::from_str(&disp) {
                res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
            }
            res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
            res.into_response()
        }
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "read error").into_response(),
    }
}
