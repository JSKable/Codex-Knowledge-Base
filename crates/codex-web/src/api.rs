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

async fn handle<T: DeserializeOwned>(res: Result<Response, gloo_net::Error>) -> Result<T, String> {
    let res = res.map_err(|e| format!("Network error: {e}"))?;
    if res.status() == 401 && token().is_some() {
        set_token(None);
        crate::state::on_unauthorized();
    }
    if !res.ok() {
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_else(|| if text.is_empty() { format!("Request failed ({status})") } else { text });
        return Err(msg);
    }
    let text = res.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(if text.is_empty() { "null" } else { &text }).map_err(|e| format!("Bad response: {e}"))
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

pub fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).as_string().unwrap_or_default()
}

/// Inside the Tauri shell, ask the native side for the embedded server's address.
pub async fn tauri_server_url() -> Option<String> {
    let w = web_sys::window()?;
    let internals = js_sys::Reflect::get(&w, &JsValue::from_str("__TAURI_INTERNALS__")).ok()?;
    if internals.is_undefined() || internals.is_null() {
        return None;
    }
    let invoke = js_sys::Reflect::get(&internals, &JsValue::from_str("invoke")).ok()?.dyn_into::<js_sys::Function>().ok()?;
    let promise = invoke.call1(&internals, &JsValue::from_str("server_url")).ok()?.dyn_into::<js_sys::Promise>().ok()?;
    wasm_bindgen_futures::JsFuture::from(promise).await.ok()?.as_string()
}

pub fn is_native_shell() -> bool {
    web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &JsValue::from_str("__TAURI_INTERNALS__")).ok())
        .map(|v| !v.is_undefined())
        .unwrap_or(false)
}
