use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;

#[component]
pub fn Login() -> impl IntoView {
    let c = ctx();
    let start_mode = |i: &ServerInfo| if i.has_users || !i.registration_open { "login" } else { "register" };
    let mode = RwSignal::new(start_mode(&c.info.get_untracked()));
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    // In the app, an empty base means the built-in server couldn't be reached, and requests
    // would go to the bundled files instead of an API. Ask for a server rather than failing later.
    let needs_server = api::base().is_empty() && api::is_native_shell();
    let error = RwSignal::new(
        current_hash()
            .split("error=")
            .nth(1)
            .map(|e| js_sys::decode_uri_component(e).ok().and_then(|s| s.as_string()).unwrap_or_default())
            .or_else(|| needs_server.then(|| "The app's built-in server isn't available. Enter your Codex server address below to continue.".to_string())),
    );
    let server = RwSignal::new(api::base());
    let show_server = RwSignal::new(needs_server);
    let show_pw = RwSignal::new(false);
    let forgot = RwSignal::new(false);

    let submit = move || {
        if api::base().is_empty() && api::is_native_shell() {
            show_server.set(true);
            error.set(Some("Enter your Codex server address below first.".to_string()));
            return;
        }
        busy.set(true);
        error.set(None);
        let req = LoginReq { email: email.get_untracked(), password: password.get_untracked(), name: Some(name.get_untracked()) };
        let path = if mode.get_untracked() == "login" { "/api/auth/login" } else { "/api/auth/register" };
        leptos::task::spawn_local(async move {
            match api::post::<_, AuthResponse>(path, &req).await {
                Ok(r) => {
                    api::set_token(Some(&r.token));
                    crate::load_session(c).await;
                    navigate("/");
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };
    // Refresh server info so the sign-up option reflects the current state (e.g. after the
    // first admin was created in this browser session and then signed out).
    if !needs_server {
        leptos::task::spawn_local(async move {
            if let Ok(i) = api::get::<ServerInfo>("/api/info").await {
                if !i.registration_open {
                    mode.set("login");
                }
                c.info.set(i);
            }
        });
    }
    let save_server = move |_| {
        let s = server.get_untracked().trim().trim_end_matches('/').to_string();
        api::store_set("codex.server", &s);
        api::set_base(&s);
        leptos::task::spawn_local(async move {
            match api::get::<ServerInfo>("/api/info").await {
                Ok(i) => {
                    error.set(None);
                    mode.set(start_mode(&i));
                    c.info.set(i);
                    c.ok("Connected");
                }
                Err(e) => c.err(format!("Couldn't reach server: {e}")),
            }
        });
    };

    view! {
        <div class="login-page">
            <div class="login-glow"></div>
            <div class="login-card">
                <div class="login-brand">
                    <div class="logo-mark big">"C"</div>
                    <h1>"Codex"</h1>
                    <p class="muted">"Docs, live notes, whiteboards, databases and video — one connected workspace."</p>
                </div>
                <Show when=move || mode.get() == "register" && !c.info.get().has_users>
                    <div class="callout info">"👋 You're the first one here — this account becomes the workspace administrator. A demo workspace is ready for you."</div>
                </Show>
                <form class="form" on:submit=move |ev| { ev.prevent_default(); submit(); }>
                    <Show when=move || mode.get() == "register">
                        <label class="field"><span>"Full name"</span>
                            <input class="input" autocomplete="name" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) placeholder="Ada Lovelace"/>
                        </label>
                    </Show>
                    <label class="field"><span>"Work email"</span>
                        <input class="input" type="email" autocomplete="email" required prop:value=move || email.get() on:input=move |ev| email.set(event_target_value(&ev)) placeholder="you@company.com"/>
                    </label>
                    <label class="field"><span class="row">"Password"<span class="grow"></span>
                        <Show when=move || mode.get() == "login">
                            <button type="button" class="link-btn xs" on:click=move |_| forgot.update(|f| *f = !*f)>"Forgot password?"</button>
                        </Show></span>
                        <div class="input-wrap">
                            <input class="input" type=move || if show_pw.get() { "text" } else { "password" } required minlength="8" autocomplete=move || if mode.get() == "login" { "current-password" } else { "new-password" }
                                prop:value=move || password.get() on:input=move |ev| password.set(event_target_value(&ev)) placeholder="At least 8 characters"/>
                            <button type="button" class="input-action" aria-label=move || if show_pw.get() { "Hide password" } else { "Show password" }
                                aria-pressed=move || show_pw.get().to_string() on:click=move |_| show_pw.update(|v| *v = !*v)>
                                {move || if show_pw.get() { "Hide" } else { "Show" }}
                            </button>
                        </div>
                    </label>
                    <Show when=move || forgot.get() && mode.get() == "login">
                        <div class="callout info sm">{move || if c.info.get().sso_enabled {
                            "Your workspace uses single sign-on: use Continue with SSO below, or reset your password with your company's identity provider."
                        } else {
                            "Ask your workspace administrator to reset it: they can set a new temporary password for you in Admin → People."
                        }}</div>
                    </Show>
                    {move || error.get().filter(|e| !e.is_empty()).map(|e| view! { <div class="form-error">{e}</div> })}
                    <button class="btn primary block lg" type="submit" disabled=move || busy.get()>
                        {move || if busy.get() { "Please wait…" } else if mode.get() == "login" { "Sign in" } else { "Create account" }}
                    </button>
                </form>
                <Show when=move || c.info.get().sso_enabled>
                    <div class="divider-text"><span>"or"</span></div>
                    <a class="btn block" href=move || api::url("/api/auth/sso/start")><Icon name="key"/>"Continue with SSO"</a>
                </Show>
                <div class="login-switch">
                    {move || if !c.info.get().registration_open {
                        view! { <span class="muted">"Need an account? Ask your workspace administrator to create one for you."</span> }.into_any()
                    } else if mode.get() == "login" {
                        view! { <span>"New here? "<a href="javascript:void(0)" on:click=move |_| mode.set("register")>"Create an account"</a></span> }.into_any()
                    } else {
                        view! { <span>"Have an account? "<a href="javascript:void(0)" on:click=move |_| mode.set("login")>"Sign in"</a></span> }.into_any()
                    }}
                </div>
                <div class="server-config" class:hidden=move || !api::is_native_shell() && server.get().is_empty() && !show_server.get()>
                    <button class="link-btn" on:click=move |_| show_server.update(|s| *s = !*s)><Icon name="globe" size=13/>" Server: "{move || { let b = server.get(); if !b.is_empty() { b } else if api::is_native_shell() { "not set".to_string() } else { "this site".to_string() } }}</button>
                    <Show when=move || show_server.get()>
                        <div class="row gap">
                            <input class="input sm" placeholder="https://codex.yourcompany.com" prop:value=move || server.get() on:input=move |ev| server.set(event_target_value(&ev))/>
                            <button class="btn sm" on:click=save_server>"Connect"</button>
                        </div>
                    </Show>
                </div>
            </div>
        </div>
    }
}
