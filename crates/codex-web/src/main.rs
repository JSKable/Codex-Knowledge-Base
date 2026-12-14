//! Codex web client.

mod admin;
mod ai_panel;
mod analytics;
mod api;
mod automations;
mod blocks_view;
mod charts;
mod comments;
mod confirm;
mod database;
mod editor;
mod glossary;
mod history;
mod home;
mod icons;
mod import;
mod inbox;
mod login;
mod page;
mod palette;
mod public;
mod realtime;
mod settings;
mod share;
mod shell;
mod space;
mod state;
mod swipe;
mod tree_dnd;
mod video;
mod wb_extra;
mod whiteboard;

use codex_core::*;
use leptos::prelude::*;
use state::*;

fn main() {
    console_error_panic_hook::set_once();
    if let Some(boot) = document().get_element_by_id("boot") {
        boot.remove();
    }
    mount_to_body(App);
}

pub async fn load_session(c: AppCtx) {
    if let Ok(info) = api::get::<ServerInfo>("/api/info").await {
        c.info.set(info);
    }
    if api::token().is_some() {
        match api::get::<User>("/api/me").await {
            Ok(u) => {
                c.user.set(Some(u));
                c.refresh_spaces();
                if let Ok(users) = api::get::<Vec<User>>("/api/users").await {
                    c.users.set(users);
                }
                if let Ok(g) = api::get::<Vec<GlossaryTerm>>("/api/glossary").await {
                    c.glossary.set(g);
                }
            }
            Err(_) => api::set_token(None),
        }
    }
}

thread_local! {
    static SCROLLS: std::cell::RefCell<std::collections::HashMap<u32, i32>> = Default::default();
    static NEXT_ENTRY: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
}

const ENTRY_KEY: &str = "codexEntry";

fn history_index() -> Option<u32> {
    let state = web_sys::window()?.history().ok()?.state().ok()?;
    let v = js_sys::Reflect::get(&state, &ENTRY_KEY.into()).ok()?;
    v.as_f64().map(|f| f as u32)
}

/// Tag the current history entry with a fresh index, keeping anything else in its state.
fn new_history_index() -> u32 {
    let i = NEXT_ENTRY.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    }) + (js_sys::Date::now() as u32 % 1_000_000) * 1000;
    if let Some(h) = web_sys::window().and_then(|w| w.history().ok()) {
        let state = h.state().ok().filter(|s| s.is_object()).unwrap_or_else(|| js_sys::Object::new().into());
        let copy = js_sys::Object::assign(&js_sys::Object::new(), &state.into());
        let _ = js_sys::Reflect::set(&copy, &ENTRY_KEY.into(), &(i as f64).into());
        let _ = h.replace_state(&copy, "");
    }
    i
}

/// Scroll the content area once the new page is tall enough (its data loads
/// asynchronously); give up after about a second.
fn restore_scroll(target: i32, attempt: u32) {
    let Some(el) = document().query_selector(".content").ok().flatten() else { return };
    el.set_scroll_top(target);
    if target > 0 && el.scroll_top() < target - 4 && attempt < 20 {
        set_timeout(move || restore_scroll(target, attempt + 1), std::time::Duration::from_millis(50));
    }
}

/// Every keyboard shortcut, opened with "?".
#[component]
fn ShortcutSheet(on_close: Callback<()>) -> impl IntoView {
    let groups: [(&str, &[(&str, &str)]); 5] = [
        ("Everywhere", &[("⌘K", "Search or ask"), ("?", "This list"), ("Esc", "Close a menu, panel or dialog")]),
        ("Reading a page", &[("E", "Edit"), ("C", "Comments"), ("H", "Version history"), ("A", "Page analytics"), ("S", "Star"), ("⇧S", "Share")]),
        ("Writing", &[("/", "Insert a block"), ("@", "Mention a person, page or date"), ("[[", "Link to a page"), ("⌘B ⌘I ⌘U", "Bold, italic, underline"), ("⌘K", "Link selected text"), ("Tab / ⇧Tab", "Indent / outdent"), ("⌘Z / ⌘⇧Z", "Undo / redo"), ("⌘D", "Duplicate block"), ("⌥⇧↑ / ⌥⇧↓", "Move block up / down"), ("Esc", "Stop editing")]),
        ("Markdown", &[("# ## ###", "Headings"), ("- or *", "Bulleted list"), ("1.", "Numbered list"), ("[]", "To-do"), (">", "Quote"), ("```", "Code")]),
        ("Whiteboard", &[("V", "Select"), ("H", "Hand (pan)"), ("S", "Sticky note"), ("R / O / D", "Rectangle, ellipse, diamond"), ("T", "Text"), ("A", "Arrow"), ("P", "Pen"), ("⌫", "Delete selection")]),
    ];
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal wide shortcuts" role="dialog" aria-modal="true" aria-label="Keyboard shortcuts" on:click=|ev| ev.stop_propagation()>
                <div class="modal-head"><h2>"Keyboard shortcuts"</h2>
                    <button class="icon-btn ghost" aria-label="Close" on:click=move |_| on_close.run(())><icons::Icon name="x"/></button></div>
                <p class="muted sm">"On Windows and Linux use Ctrl for ⌘ and Alt for ⌥."</p>
                <div class="shortcut-grid">
                    {groups.into_iter().map(|(title, rows)| view! {
                        <section>
                            <h3>{title}</h3>
                            {rows.iter().map(|(k, d)| view! { <div class="shortcut"><span class="grow">{*d}</span><kbd>{*k}</kbd></div> }).collect_view()}
                        </section>
                    }).collect_view()}
                </div>
            </div>
        </div>
    }
}

#[component]
fn App() -> impl IntoView {
    let c = AppCtx::new();
    provide_context(c);
    let booted = RwSignal::new(false);

    // routing
    let route = c.route;
    // Each history entry gets an index in its state; leaving a page remembers its scroll
    // position under that index, and Back/Forward to it restores it. New pages start at
    // the top.
    let current_entry = StoredValue::new(history_index().unwrap_or_else(|| new_history_index()));
    let handle = window_event_listener(leptos::ev::hashchange, move |_| {
        if let Some(el) = document().query_selector(".content").ok().flatten() {
            SCROLLS.with(|m| m.borrow_mut().insert(current_entry.get_value(), el.scroll_top()));
        }
        let (idx, revisit) = match history_index() {
            Some(i) => (i, true),
            None => (new_history_index(), false),
        };
        current_entry.set_value(idx);
        route.set(Route::parse(&current_hash()));
        let target = if revisit { SCROLLS.with(|m| m.borrow().get(&idx).copied()).unwrap_or(0) } else { 0 };
        restore_scroll(target, 0);
    });
    on_cleanup(move || handle.remove());

    crate::settings::apply_display_prefs();
    // theme
    Effect::new(move |_| {
        let t = c.theme.get();
        if let Some(el) = document().document_element() {
            let _ = el.set_attribute("data-theme", &t);
        }
        api::store_set("codex.theme", &t);
    });

    // global shortcuts
    let help = RwSignal::new(false);
    let kb = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "?" && !typing_in_field(&ev) && !ev.meta_key() && !ev.ctrl_key() {
            ev.prevent_default();
            help.update(|h| *h = !*h);
        }
        if ev.key() == "Escape" && help.get_untracked() {
            help.set(false);
        }
        if (ev.meta_key() || ev.ctrl_key()) && ev.key().eq_ignore_ascii_case("k") {
            ev.prevent_default();
            c.palette.update(|p| *p = !*p);
        }
        if ev.key() == "Escape" {
            c.palette.set(false);
        }
        // Back/Forward in the desktop app, which has no browser buttons: ⌘[ ⌘] (Ctrl on
        // Windows/Linux) and Alt+←/→. Browsers already handle these themselves.
        if api::is_native_shell() && !typing_in_field(&ev) {
            let mod_key = ev.meta_key() || ev.ctrl_key();
            let back = (mod_key && ev.key() == "[") || (ev.alt_key() && ev.key() == "ArrowLeft");
            let fwd = (mod_key && ev.key() == "]") || (ev.alt_key() && ev.key() == "ArrowRight");
            if back || fwd {
                ev.prevent_default();
                if let Ok(h) = window().history() {
                    let _ = if back { h.back() } else { h.forward() };
                }
            }
        }
    });
    on_cleanup(move || kb.remove());

    // boot
    leptos::task::spawn_local(async move {
        if let Some(saved) = api::store_get("codex.server").filter(|s| !s.is_empty()) {
            api::set_base(&saved);
        } else if let Some(native) = api::tauri_server_url().await {
            api::set_base(&native);
        }
        if let Route::Sso(token) = c.route.get_untracked() {
            if !token.is_empty() {
                api::set_token(Some(&token));
            }
            navigate("/");
        }
        load_session(c).await;
        booted.set(true);
    });

    // poll notification count
    let poll = set_interval_with_handle(
        move || {
            if c.user.get_untracked().is_some() {
                leptos::task::spawn_local(async move {
                    if let Ok(n) = api::get::<Vec<Notification>>("/api/notifications").await {
                        c.unread.set(n.iter().filter(|n| !n.read).count());
                    }
                });
            }
        },
        std::time::Duration::from_secs(30),
    )
    .ok();
    on_cleanup(move || {
        if let Some(p) = poll {
            p.clear();
        }
    });

    view! {
        {move || {
            if !booted.get() {
                return view! { <div class="splash"><div class="logo-mark big">"C"</div></div> }.into_any();
            }
            match c.route.get() {
                Route::Share { token, page } => view! { <public::PublicView token=token page=page/> }.into_any(),
                _ if c.user.get().is_none() => view! { <login::Login/> }.into_any(),
                Route::Embed(id) => view! { <div class="embed-shell"><page::PageView id=id embed=true/></div> }.into_any(),
                _ => view! { <shell::Shell/> }.into_any(),
            }
        }}
        <Toasts/>
        <Show when=move || help.get()>
            <ShortcutSheet on_close=Callback::new(move |_| help.set(false))/>
        </Show>
        <ai_panel::AiResultHost/>
    }
}

#[component]
fn Toasts() -> impl IntoView {
    let c = ctx();
    view! {
        <div class="toasts" aria-live="polite" aria-relevant="additions">
            <For each=move || c.toasts.get() key=|t| t.id let:t>
                // errors interrupt; the rest wait their turn. The icon says the kind too, not
                // only the colour.
                <div class=format!("toast toast-{}", t.kind) role=if t.kind == "err" || t.kind == "error" { "alert" } else { "status" }>
                    <span class="toast-icon" aria-hidden="true">{match t.kind.as_str() { "err" | "error" => "⚠", "ok" => "✓", _ => "ℹ" }}</span>
                    <span class="sr-only">{match t.kind.as_str() { "err" | "error" => "Error: ", "ok" => "Done: ", _ => "" }}</span>
                    <span>{t.text.clone()}</span>
                    {t.action.clone().map(|label| {
                        let id = t.id;
                        view! { <button class="toast-action" on:click=move |_| run_toast_action(id)>{label}</button> }
                    })}
                </div>
            </For>
        </div>
    }
}
