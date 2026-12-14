//! HTTP client for the Codex API. The server base URL is "" (same origin) on the web and the
//! embedded/remote server URL inside the desktop & mobile shells.

use gloo_net::http::{Request, RequestBuilder, Response};
use serde::{de::DeserializeOwned, Serialize};
use std::cell::RefCell;
use wasm_bindgen::{JsCast, JsValue};

thread_local! {
    static BASE: RefCell<String> = RefCell::new(String::new());
}

pub fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

pub fn store_get(k: &str) -> Option<String> {
    storage()?.get_item(k).ok()?
}

pub fn store_set(k: &str, v: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(k, v);
    }
}

pub fn store_del(k: &str) {
    if let Some(s) = storage() {
        let _ = s.remove_item(k);
    }
}

pub fn base() -> String {
    BASE.with(|b| b.borrow().clone())
}

pub fn set_base(url: &str) {
    BASE.with(|b| *b.borrow_mut() = url.trim_end_matches('/').to_string());
}

pub fn token() -> Option<String> {
    store_get("codex.token")
}

pub fn set_token(t: Option<&str>) {
    match t {
        Some(t) => store_set("codex.token", t),
        None => store_del("codex.token"),
    }
}

/// Absolute URL for an API path.
pub fn url(path: &str) -> String {
    format!("{}{}", base(), path)
}

/// URL usable in <img>/<video> (token in query string).
pub fn media_url(id: &str) -> String {
    let t = token().unwrap_or_default();
    format!("{}/api/media/{id}?token={t}", base())
}

pub fn ws_url(page_id: &str) -> String {
    let b = base();
    let origin = if b.is_empty() {
        web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default()
    } else {
        b
    };
    let ws = origin.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    format!("{ws}/ws/{page_id}?token={}", token().unwrap_or_default())
}

fn auth(r: RequestBuilder) -> RequestBuilder {
    match token() {
        Some(t) => r.header("Authorization", &format!("Bearer {t}")),
        None => r,
    }
}

/// What a failed request means for the person, in plain words. The server's own message is
/// kept when it already explains itself; bare status codes and technical errors are not.
pub fn plain_error(status: u16, server_msg: &str) -> String {
    let m = server_msg.trim();
    let technical = m.is_empty()
        || m.starts_with("Request failed")
        || m.starts_with('<')
        || m == "Not found"
        || m.starts_with("database error")
        || m.contains("rusqlite")
        || m.contains(" at line ")
        || m.contains("expected ")
        || m.contains("SQLITE")
        || m.contains("panicked")
        || m.contains("Failed to deserialize")
        || m.contains("Failed to parse")
        || m.contains("missing field")
        || m.contains("unknown variant")
        || m.contains("invalid type");
    if !technical {
        return m.to_string();
    }
    match status {
        400 | 422 => "Something about that wasn't accepted. Check what you entered and try again.".into(),
        401 => "Your session has ended. Sign in again to continue.".into(),
        403 => "You don't have permission to do that. Ask a space admin for access.".into(),
        404 => "That doesn't exist anymore — it may have been moved, archived or deleted.".into(),
        409 => "Someone else changed this at the same time. Reload to see their changes, then try again.".into(),
        413 => "That's too large to upload.".into(),
        429 => "Too many requests at once. Wait a moment and try again.".into(),
        502..=504 => "The server is restarting or unreachable. Try again in a moment.".into(),
        _ => "Something went wrong on the server. Try again in a moment; if it keeps happening, tell your admin.".into(),
    }
}

/// A network failure, in plain words.
fn offline_error() -> String {
    let online = web_sys::window().map(|w| w.navigator().on_line()).unwrap_or(true);
    if online {
        "Can't reach the server. Check your connection, then try again.".into()
    } else {
        "You're offline. Reconnect to the internet, then try again.".into()
    }
}

async fn handle<T: DeserializeOwned>(res: Result<Response, gloo_net::Error>) -> Result<T, String> {
    let res = res.map_err(|_| offline_error())?;
    if res.status() == 401 && token().is_some() {
        set_token(None);
        crate::state::on_unauthorized();
    }
    if !res.ok() {
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["error"].as_str().map(String::from)).unwrap_or(text);
        return Err(plain_error(status, &msg));
    }
    let text = res.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(if text.is_empty() { "null" } else { &text }).map_err(|e| {
        if text.trim_start().starts_with('<') {
            not_api_error()
        } else {
            {
                let _ = e;
                "The server sent a reply this version of Codex doesn't understand. Reload the page; if that doesn't help, the app may need updating.".to_string()
            }
        }
    })
}

/// POST and read the reply as newline-delimited JSON, calling `on_item` for each line as it
/// arrives (used for streamed AI answers).
pub async fn post_stream<B: Serialize, T: DeserializeOwned>(path: &str, body: &B, mut on_item: impl FnMut(T)) -> Result<(), String> {
    let req = auth(Request::post(&url(path))).json(body).map_err(|e| e.to_string())?;
    let res = req.send().await.map_err(|_| offline_error())?;
    if !res.ok() {
        // same error handling as ordinary requests
        return handle::<serde_json::Value>(Ok(res)).await.map(|_| ());
    }
    let stream = res.body().ok_or("Empty response")?;
    let reader: web_sys::ReadableStreamDefaultReader = stream.get_reader().dyn_into().map_err(|_| "Can't read the response".to_string())?;
    let mut buf: Vec<u8> = vec![];
    loop {
        let chunk = wasm_bindgen_futures::JsFuture::from(reader.read()).await.map_err(|_| "The connection dropped".to_string())?;
        let done = js_sys::Reflect::get(&chunk, &JsValue::from_str("done")).ok().and_then(|v| v.as_bool()).unwrap_or(true);
        if let Ok(v) = js_sys::Reflect::get(&chunk, &JsValue::from_str("value")) {
            if let Some(a) = v.dyn_ref::<js_sys::Uint8Array>() {
                buf.extend(a.to_vec());
            }
        }
        while let Some(i) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            if let Ok(item) = serde_json::from_slice::<T>(&line) {
                on_item(item);
            }
        }
        if done {
            return Ok(());
        }
    }
}

/// Message for a reply that is a web page rather than API JSON: the base URL points at
/// something that is not a Codex server (or, in the app, at the bundled files).
fn not_api_error() -> String {
    let b = base();
    if b.is_empty() && is_native_shell() {
        "The app's built-in server isn't available. Tap \"Server\" below and enter your Codex server address.".to_string()
    } else if b.is_empty() {
        "This site didn't answer like a Codex server. Check the server address below.".to_string()
    } else {
        format!("{b} didn't answer like a Codex server. Check the server address below.")
    }
}

/// True when running inside the Tauri desktop/mobile shell rather than a browser.
pub fn is_native_shell() -> bool {
    let Some(w) = web_sys::window() else { return false };
    if js_sys::Reflect::get(&w, &JsValue::from_str("__TAURI_INTERNALS__")).map(|v| !v.is_undefined() && !v.is_null()).unwrap_or(false) {
        return true;
    }
    let loc = w.location();
    let host = loc.hostname().unwrap_or_default();
    let proto = loc.protocol().unwrap_or_default();
    proto == "tauri:" || host == "tauri.localhost"
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    handle(auth(Request::get(&url(path))).send().await).await
}

pub async fn post<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, String> {
    let req = auth(Request::post(&url(path))).json(body).map_err(|e| e.to_string())?;
    handle(req.send().await).await
}

pub async fn put<B: Serialize, T: DeserializeOwned>(path: &str, body: &B) -> Result<T, String> {
    let req = auth(Request::put(&url(path))).json(body).map_err(|e| e.to_string())?;
    handle(req.send().await).await
}

pub async fn del<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    handle(auth(Request::delete(&url(path))).send().await).await
}

pub async fn upload(blob: &web_sys::Blob, name: &str, mime: &str, space: Option<&str>) -> Result<codex_core::Media, String> {
    let mut path = format!("/api/media?name={}&mime={}", enc(name), enc(mime));
    if let Some(s) = space {
        path.push_str(&format!("&space={s}"));
    }
    let req = auth(Request::post(&url(&path))).header("Content-Type", "application/octet-stream").body(JsValue::from(blob.clone())).map_err(|e| e.to_string())?;
    handle(req.send().await).await
}

/// POST a file's raw bytes to an API path and parse the JSON reply.
pub async fn post_blob<T: DeserializeOwned>(path: &str, blob: &web_sys::Blob) -> Result<T, String> {
    let req = auth(Request::post(&url(path))).header("Content-Type", "application/octet-stream").body(JsValue::from(blob.clone())).map_err(|e| e.to_string())?;
    handle(req.send().await).await
}

pub fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

/// Inside the Tauri shell, ask the native side for the embedded server's address.
/// The Tauri IPC bridge can appear a moment after the page starts (notably on Android),
/// so keep trying for a few seconds before giving up.
pub async fn tauri_server_url() -> Option<String> {
    if !is_native_shell() {
        return None;
    }
    for attempt in 0..30 {
        if attempt > 0 {
            gloo_timers::future::TimeoutFuture::new(100).await;
        }
        match invoke_server_url().await {
            Ok(url) if !url.is_empty() => return Some(url),
            Ok(_) => {}
            Err(e) => web_sys::console::warn_1(&JsValue::from_str(&format!("server_url not ready (try {attempt}): {e:?}"))),
        }
    }
    None
}

async fn invoke_server_url() -> Result<String, JsValue> {
    tauri_invoke("server_url").await
}

/// Call a command of the native shell (see crates/codex-desktop) and return its text reply.
/// A command that fails rejects with its error message.
pub async fn tauri_invoke(cmd: &str) -> Result<String, JsValue> {
    let w = web_sys::window().ok_or("no window")?;
    let internals = js_sys::Reflect::get(&w, &JsValue::from_str("__TAURI_INTERNALS__"))?;
    if internals.is_undefined() || internals.is_null() {
        return Err("__TAURI_INTERNALS__ missing".into());
    }
    let invoke = js_sys::Reflect::get(&internals, &JsValue::from_str("invoke"))?.dyn_into::<js_sys::Function>()?;
    let promise = invoke.call1(&internals, &JsValue::from_str(cmd))?.dyn_into::<js_sys::Promise>()?;
    Ok(wasm_bindgen_futures::JsFuture::from(promise).await?.as_string().unwrap_or_default())
}
