use codex_core::*;
use leptos::prelude::*;
use std::cell::RefCell;

#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Home,
    Portal,
    Login,
    Space(String),
    Page { id: String, comment: Option<String>, row: Option<String> },
    Search(String),
    Ai(String),
    Analytics,
    Automations,
    Admin(String),
    Glossary,
    Settings,
    Inbox,
    Share { token: String, page: Option<String> },
    Embed(String),
    Sso(String),
}

fn query_param(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| kv.strip_prefix(&format!("{key}="))).map(|v| js_sys::decode_uri_component(v).ok().and_then(|s| s.as_string()).unwrap_or_else(|| v.to_string()))
}

impl Route {
    pub fn parse(hash: &str) -> Route {
        let h = hash.trim_start_matches('#');
        let (path, q) = h.split_once('?').unwrap_or((h, ""));
        let parts: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
        match parts.as_slice() {
            [] => Route::Home,
            ["portal"] => Route::Portal,
            ["login"] => Route::Login,
            ["space", id] => Route::Space(id.to_string()),
            ["page", id] => Route::Page { id: id.to_string(), comment: query_param(q, "comment"), row: query_param(q, "row") },
            ["search"] => Route::Search(query_param(q, "q").unwrap_or_default()),
            ["ai"] => Route::Ai(query_param(q, "q").unwrap_or_default()),
            ["analytics"] => Route::Analytics,
            ["automations"] => Route::Automations,
            ["admin"] => Route::Admin("users".into()),
            ["admin", tab] => Route::Admin(tab.to_string()),
            ["glossary"] => Route::Glossary,
            ["settings"] => Route::Settings,
            ["inbox"] => Route::Inbox,
            ["s", token] => Route::Share { token: token.to_string(), page: query_param(q, "page") },
            ["embed", id] => Route::Embed(id.to_string()),
            ["sso"] => Route::Sso(query_param(q, "token").unwrap_or_default()),
            _ => Route::Home,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u32,
    pub kind: String,
    pub text: String,
    /// Label of the toast's button (Undo…); its action is in TOAST_ACTIONS.
    pub action: Option<String>,
}

thread_local! {
    static TOAST_ACTIONS: RefCell<std::collections::HashMap<u32, Callback<()>>> = Default::default();
}

/// Run a toast's action (its button was pressed) and dismiss it.
pub fn run_toast_action(id: u32) {
    if let Some(cb) = TOAST_ACTIONS.with(|m| m.borrow_mut().remove(&id)) {
        cb.run(());
    }
    if let Some(c) = try_ctx() {
        c.toasts.update(|v| v.retain(|t| t.id != id));
    }
}

#[derive(Clone, Copy)]
pub struct AppCtx {
    pub user: RwSignal<Option<User>>,
    pub route: RwSignal<Route>,
    pub spaces: RwSignal<Vec<Space>>,
    pub toasts: RwSignal<Vec<Toast>>,
    pub info: RwSignal<ServerInfo>,
    pub palette: RwSignal<bool>,
    pub theme: RwSignal<String>,
    pub tree_rev: RwSignal<u32>,
    pub users: RwSignal<Vec<User>>,
    pub glossary: RwSignal<Vec<GlossaryTerm>>,
    pub sidebar_open: RwSignal<bool>,
    pub new_page: RwSignal<Option<(String, Option<String>)>>,
    pub unread: RwSignal<usize>,
    /// Starred pages, shown at the top of the sidebar.
    pub favorites: RwSignal<Vec<PageMeta>>,
}

thread_local! {
    static CTX: RefCell<Option<AppCtx>> = const { RefCell::new(None) };
}

impl AppCtx {
    pub fn new() -> Self {
        let theme = crate::api::store_get("codex.theme").unwrap_or_else(|| "dark".into());
        let c = AppCtx {
            user: RwSignal::new(None),
            route: RwSignal::new(Route::parse(&current_hash())),
            spaces: RwSignal::new(vec![]),
            toasts: RwSignal::new(vec![]),
            info: RwSignal::new(ServerInfo::default()),
            palette: RwSignal::new(false),
            theme: RwSignal::new(theme),
            tree_rev: RwSignal::new(0),
            users: RwSignal::new(vec![]),
            glossary: RwSignal::new(vec![]),
            // Phones start with the drawer closed so the page is visible.
            sidebar_open: RwSignal::new(!crate::swipe::is_mobile()),
            new_page: RwSignal::new(None),
            unread: RwSignal::new(0),
            favorites: RwSignal::new(vec![]),
        };
        CTX.with(|x| *x.borrow_mut() = Some(c));
        c
    }

    /// A toast with a button (e.g. Undo), shown a little longer than usual.
    pub fn toast_action(&self, kind: &str, text: impl Into<String>, label: &str, action: Callback<()>) {
        let id = (js_sys::Math::random() * 1e9) as u32;
        TOAST_ACTIONS.with(|m| m.borrow_mut().insert(id, action));
        self.toasts.update(|v| v.push(Toast { id, kind: kind.into(), text: text.into(), action: Some(label.into()) }));
        let toasts = self.toasts;
        set_timeout(
            move || {
                TOAST_ACTIONS.with(|m| m.borrow_mut().remove(&id));
                toasts.update(|v| v.retain(|t| t.id != id));
            },
            std::time::Duration::from_millis(7000),
        );
    }

    pub fn toast(&self, kind: &str, text: impl Into<String>) {
        let id = (js_sys::Math::random() * 1e9) as u32;
        let t = Toast { id, kind: kind.into(), text: text.into(), action: None };
        self.toasts.update(|v| v.push(t));
        let toasts = self.toasts;
        set_timeout(move || toasts.update(|v| v.retain(|t| t.id != id)), std::time::Duration::from_millis(4200));
    }

    pub fn err(&self, e: impl Into<String>) {
        self.toast("error", e);
    }

    pub fn ok(&self, e: impl Into<String>) {
        self.toast("ok", e);
    }

    /// Whether AI features are enabled for the workspace (tracked; re-renders when an admin
    /// flips the setting). Older servers never send `ai_off`, so AI stays visible for them.
    pub fn ai_enabled(&self) -> bool {
        self.info.with(|i| !i.flags.iter().any(|f| f == "ai_off"))
    }

    pub fn ai_enabled_untracked(&self) -> bool {
        self.info.with_untracked(|i| !i.flags.iter().any(|f| f == "ai_off"))
    }

    pub fn me(&self) -> User {
        self.user.get_untracked().unwrap_or_default()
    }

    pub fn refresh_spaces(&self) {
        let spaces = self.spaces;
        leptos::task::spawn_local(async move {
            if let Ok(s) = crate::api::get::<Vec<Space>>("/api/spaces").await {
                spaces.set(s);
            }
        });
        self.tree_rev.update(|v| *v += 1);
        self.refresh_favorites();
    }

    pub fn refresh_favorites(&self) {
        let favorites = self.favorites;
        leptos::task::spawn_local(async move {
            if let Ok(f) = crate::api::get::<Vec<PageMeta>>("/api/favorites").await {
                favorites.set(f);
            }
        });
    }

    pub fn user_name(&self, id: &str) -> String {
        self.users.with_untracked(|u| u.iter().find(|u| u.id == id).map(|u| u.name.clone())).unwrap_or_else(|| "Someone".into())
    }
}

pub fn ctx() -> AppCtx {
    use_context::<AppCtx>().or_else(|| CTX.with(|c| *c.borrow())).expect("app context")
}

/// The app context outside the component tree (e.g. in global event listeners).
pub fn try_ctx() -> Option<AppCtx> {
    CTX.with(|c| *c.borrow())
}

pub fn on_unauthorized() {
    if let Some(c) = CTX.with(|c| *c.borrow()) {
        c.user.set(None);
    }
}

pub fn current_hash() -> String {
    web_sys::window().and_then(|w| w.location().hash().ok()).unwrap_or_default()
}

pub fn navigate(path: &str) {
    if let Some(w) = web_sys::window() {
        let h = if path.starts_with('#') { path.to_string() } else { format!("#{path}") };
        if crate::swipe::on_drawer_entry() {
            // Leaving from the open drawer: take the drawer's history entry's
            // place, so Back returns to the previous page in one press.
            let _ = w.location().replace(&h);
        } else {
            let _ = w.location().set_hash(&h);
        }
    }
}

pub fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

pub fn ago(at: i64) -> String {
    codex_core::text::fmt_ago(now_ms(), at)
}

/// "Dec 21" (with the year only when it isn't this year).
pub fn short_day(at: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(at as f64));
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &"month".into(), &"short".into());
    let _ = js_sys::Reflect::set(&opts, &"day".into(), &"numeric".into());
    if d.get_full_year() != js_sys::Date::new_0().get_full_year() {
        let _ = js_sys::Reflect::set(&opts, &"year".into(), &"numeric".into());
    }
    d.to_locale_date_string("en-US", &opts).as_string().unwrap_or_default()
}

pub fn fmt_date(at: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(at as f64));
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &"dateStyle".into(), &"medium".into());
    let _ = js_sys::Reflect::set(&opts, &"timeStyle".into(), &"short".into());
    d.to_locale_string("en-US", &opts).as_string().unwrap_or_default()
}

pub fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "live" => "⚡",
        "whiteboard" => "🧩",
        "database" => "🗃️",
        _ => "📄",
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "live" => "Live doc",
        "whiteboard" => "Whiteboard",
        "database" => "Database",
        _ => "Page",
    }
}

pub fn page_icon(p: &PageMeta) -> String {
    if p.icon.is_empty() {
        kind_icon(&p.kind).to_string()
    } else {
        p.icon.clone()
    }
}

pub fn uid() -> String {
    let a = (js_sys::Math::random() * 1e16) as u64;
    let b = (js_sys::Math::random() * 1e16) as u64;
    format!("{:08x}{:08x}", a as u32, b as u32)
}

/// Run an async task and toast its error.
pub fn spawn<F>(f: F)
where
    F: std::future::Future<Output = Result<(), String>> + 'static,
{
    let c = ctx();
    leptos::task::spawn_local(async move {
        if let Err(e) = f.await {
            c.err(e);
        }
    });
}

pub fn confirm(msg: &str) -> bool {
    web_sys::window().and_then(|w| w.confirm_with_message(msg).ok()).unwrap_or(false)
}

pub fn prompt(msg: &str, default: &str) -> Option<String> {
    web_sys::window().and_then(|w| w.prompt_with_message_and_default(msg, default).ok()).flatten()
}

pub fn copy_text(s: &str) {
    if let Some(w) = web_sys::window() {
        let p = w.navigator().clipboard().write_text(s);
        // swallow permission errors (e.g. insecure context) instead of an unhandled rejection
        leptos::task::spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(p).await;
        });
    }
}

pub fn origin() -> String {
    let b = crate::api::base();
    if !b.is_empty() {
        return b;
    }
    web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default()
}

/// True when a key event comes from a text field or editable block, where single-key
/// shortcuts must not fire.
pub fn typing_in_field(ev: &web_sys::KeyboardEvent) -> bool {
    use wasm_bindgen::JsCast;
    let Some(el) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return false };
    let tag = el.tag_name().to_ascii_lowercase();
    matches!(tag.as_str(), "input" | "textarea" | "select")
        || el.closest("[contenteditable=true], [contenteditable=''], .modal, .popover").ok().flatten().is_some()
}

/// Say something to screen-reader users (polite live region in the shell).
pub fn announce(text: &str) {
    if let Some(el) = document().get_element_by_id("announcer") {
        // clear first so repeating the same words is announced again
        el.set_text_content(Some(""));
        let t = text.to_string();
        set_timeout(move || el.set_text_content(Some(&t)), std::time::Duration::from_millis(60));
    }
}

/// A loading placeholder shaped like what's coming: `page`, `list`, `cards` or `table`.
#[component]
pub fn Skeleton(#[prop(into)] kind: String, #[prop(default = 4)] rows: usize) -> impl IntoView {
    let body = match kind.as_str() {
        "page" => view! {
            <div class="sk sk-line w40 tall"></div>
            <div class="sk sk-line w25 thin"></div>
            {[92usize, 100, 86, 97, 64, 0, 88, 95, 70].into_iter().map(|w| if w == 0 { view! { <div class="sk-gap"></div> }.into_any() } else { view! { <div class="sk sk-line" style=format!("width:{w}%")></div> }.into_any() }).collect_view()}
        }
        .into_any(),
        "cards" => view! { <div class="sk-cards">{(0..rows.max(3)).map(|_| view! { <div class="sk sk-card"></div> }).collect_view()}</div> }.into_any(),
        "table" => view! {
            <div class="sk-table">
                <div class="sk sk-line thin w100"></div>
                {(0..rows).map(|i| view! { <div class="sk-tr"><div class="sk sk-line" style=format!("width:{}%", 30 + (i * 17) % 25)></div><div class="sk sk-line w15"></div><div class="sk sk-line w20"></div></div> }).collect_view()}
            </div>
        }
        .into_any(),
        _ => view! {
            {(0..rows).map(|i| view! {
                <div class="sk-row"><div class="sk sk-dot"></div><div class="grow"><div class="sk sk-line" style=format!("width:{}%", 45 + (i * 23) % 40)></div><div class="sk sk-line thin w25"></div></div></div>
            }).collect_view()}
        }
        .into_any(),
    };
    view! { <div class="skeleton-wrap" aria-busy="true"><span class="sr-only">"Loading…"</span>{body}</div> }
}
