//! Codex web client.

mod admin;
mod ai_panel;
mod analytics;
mod api;
mod automations;
mod blocks_view;
mod charts;
mod comments;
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

#[component]
fn App() -> impl IntoView {
    let c = AppCtx::new();
    provide_context(c);
    let booted = RwSignal::new(false);

    // routing
    let route = c.route;
    let handle = window_event_listener(leptos::ev::hashchange, move |_| {
        route.set(Route::parse(&current_hash()));
        if let Some(el) = document().query_selector(".content").ok().flatten() {
            el.set_scroll_top(0);
        }
    });
    on_cleanup(move || handle.remove());

    // theme
    Effect::new(move |_| {
        let t = c.theme.get();
        if let Some(el) = document().document_element() {
            let _ = el.set_attribute("data-theme", &t);
        }
        api::store_set("codex.theme", &t);
    });

    // global shortcuts
    let kb = window_event_listener(leptos::ev::keydown, move |ev| {
        if (ev.meta_key() || ev.ctrl_key()) && ev.key().eq_ignore_ascii_case("k") {
            ev.prevent_default();
            c.palette.update(|p| *p = !*p);
        }
        if ev.key() == "Escape" {
            c.palette.set(false);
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
        <ai_panel::AiResultHost/>
    }
}

#[component]
fn Toasts() -> impl IntoView {
    let c = ctx();
    view! {
        <div class="toasts">
            <For each=move || c.toasts.get() key=|t| t.id let:t>
                <div class=format!("toast toast-{}", t.kind)>{t.text.clone()}</div>
            </For>
        </div>
    }
}
