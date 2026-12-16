//! Personal settings: profile, appearance, API tokens, server connection (desktop/mobile).

use crate::{api, icons::Icon, shell::Avatar, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;

#[component]
pub fn Settings() -> impl IntoView {
    let c = ctx();
    let me = c.me();
    let name = RwSignal::new(me.name.clone());
    let color = RwSignal::new(me.color.clone());
    let pw = RwSignal::new(String::new());
    let tokens = RwSignal::new(Vec::<ApiToken>::new());
    let new_token = RwSignal::new(None::<String>);
    let server = RwSignal::new(api::store_get("codex.server").unwrap_or_default());
    let load_tokens = move || {
        leptos::task::spawn_local(async move {
            tokens.set(api::get("/api/tokens").await.unwrap_or_default());
        });
    };
    load_tokens();
    let save_profile = move |_| {
        let body = json!({ "name": name.get_untracked(), "color": color.get_untracked() });
        spawn(async move {
            let u: User = api::put("/api/me", &body).await?;
            ctx().user.set(Some(u));
            ctx().ok("Profile saved");
            Ok(())
        });
    };
    let save_pw = move |_| {
        let p = pw.get_untracked();
        spawn(async move {
            let _: User = api::put("/api/me", &json!({ "password": p })).await?;
            pw.set(String::new());
            ctx().ok("Password changed");
            Ok(())
        });
    };
    let create_token = move |_| {
        let Some(n) = prompt("Token name (e.g. “BI dashboard”)", "") else { return };
        spawn(async move {
            let t: ApiToken = api::post("/api/tokens", &json!({ "name": n })).await?;
            new_token.set(Some(t.token));
            load_tokens();
            Ok(())
        });
    };
    let save_server = move |_| {
        let s = server.get_untracked().trim().trim_end_matches('/').to_string();
        if s.is_empty() {
            api::store_del("codex.server");
        } else {
            api::store_set("codex.server", &s);
        }
        api::set_token(None);
        let _ = window().location().reload();
    };
    let native = api::is_native_shell();
    view! {
        <div class="page-wrap">
            <h1>"Settings"</h1>
            <div class="card">
                <h3>"Profile"</h3>
                <div class="row gap">
                    {move || view! { <Avatar name=name.get() color=color.get() size=48/> }}
                    <div class="grow">
                        <label class="field">"Display name"<input class="input" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
                        <div class="row gap wrap">
                            {PRESENCE_COLORS.iter().map(|col| view! { <button class="swatch round" class:active=move || color.get() == *col style=format!("background:{col}") on:click=move |_| color.set(col.to_string())></button> }).collect_view()}
                        </div>
                    </div>
                </div>
                <div class="muted sm">{format!("{} · @{} · {} · release ring: {}", me.email, me.handle, me.role, me.ring)}</div>
                <div class="row gap end"><button class="btn primary sm" on:click=save_profile>"Save profile"</button></div>
            </div>
            <div class="card">
                <h3>"Appearance"</h3>
                <div class="seg">
                    {["dark", "light"].into_iter().map(|t| view! { <button class:active=move || c.theme.get() == t aria-pressed=move || (c.theme.get() == t).to_string() on:click=move |_| c.theme.set(t.into())><Icon name=if t == "dark" { "moon" } else { "sun" } size=14/>{if t == "dark" { "Dark" } else { "Light" }}</button> }).collect_view()}
                </div>
                <TextSize/>
            </div>
            <div class="card">
                <h3>"Password"</h3>
                <div class="row gap">
                    <input class="input grow" type="password" placeholder="New password (8+ characters)" prop:value=move || pw.get() on:input=move |ev| pw.set(event_target_value(&ev))/>
                    <button class="btn sm" disabled=move || pw.get().len() < 8 on:click=save_pw>"Change password"</button>
                </div>
            </div>
            <div class="card">
                <div class="row gap"><h3 class="grow">"API tokens"</h3><button class="btn sm" on:click=create_token><Icon name="plus" size=14/>"New token"</button></div>
                <p class="muted sm">"Use a token as "<code>"Authorization: Bearer …"</code>" for the read API ("<code>"/api/v1/databases/{id}/rows"</code>", "<code>"/api/v1/pages/{id}"</code>") and the full REST API. Tokens act with your permissions."</p>
                {move || new_token.get().map(|t| view! {
                    <div class="callout warning"><span>"🔑"</span><div>"Copy your token now — it won't be shown again:"<input class="input mono" readonly=true prop:value=t/></div></div>
                })}
                <div class="list">
                    {move || tokens.get().into_iter().map(|t| {
                        let prefix = t.token.clone();
                        view! {
                            <div class="list-row">
                                <Icon name="key" size=14/>
                                <b>{t.name.clone()}</b>
                                <code class="muted xs">{format!("{}…", t.token)}</code>
                                <span class="grow muted xs">{format!("created {}", ago(t.created_at))}</span>
                                <button class="icon-btn danger" title="Revoke" on:click=move |_| {
                                    let p = prefix.clone();
                                    spawn(async move { let _: serde_json::Value = api::del(&format!("/api/tokens/{p}")).await?; load_tokens(); Ok(()) });
                                }><Icon name="trash" size=14/></button>
                            </div>
                        }
                    }).collect_view()}
                </div>
            </div>
            <NotificationPrefs/>
            <ConnectClaude/>
            <div class="card">
                <h3>"Server"</h3>
                <p class="muted sm">{if native { "The desktop/mobile app includes a private built-in server. Point it at your team's hosted Codex to collaborate." } else { "This web app talks to the server it was loaded from. You can point it at another Codex server." }}</p>
                <div class="row gap">
                    <input class="input grow" placeholder=if native { "Built-in server (leave empty)" } else { "Same origin (leave empty)" } prop:value=move || server.get() on:input=move |ev| server.set(event_target_value(&ev))/>
                    <button class="btn sm" on:click=save_server>"Connect"</button>
                </div>
                <div class="muted xs">{move || format!("Connected to {} · Codex {} · AI: {}", origin(), c.info.get().version, c.info.get().ai_provider)}</div>
            </div>
            {native.then(|| {
                let checking = RwSignal::new(false);
                let check = move |_| {
                    checking.set(true);
                    leptos::task::spawn_local(async move {
                        let r = api::tauri_invoke("check_for_updates").await;
                        checking.set(false);
                        match r {
                            Ok(msg) => ctx().ok(msg),
                            Err(e) => ctx().err(e.as_string().unwrap_or_else(|| "Couldn't check for updates".into())),
                        }
                    });
                };
                view! {
                    <div class="card">
                        <h3>"App updates"</h3>
                        <p class="muted sm">"Codex checks for a new version each time it starts and asks before installing it."</p>
                        <button class="btn sm" disabled=move || checking.get() on:click=check>
                            <Icon name="refresh" size=14/>{move || if checking.get() { "Checking…" } else { "Check for updates" }}
                        </button>
                    </div>
                }
            })}
        </div>
    }
}

#[component]
fn NotificationPrefs() -> impl IntoView {
    let prefs = RwSignal::new(None::<NotificationSettings>);
    leptos::task::spawn_local(async move {
        if let Ok(p) = api::get::<NotificationSettings>("/api/me/notifications").await {
            prefs.set(Some(p));
        }
    });
    let save = move |p: NotificationSettings| {
        prefs.set(Some(p.clone()));
        spawn(async move {
            let saved: NotificationSettings = api::put("/api/me/notifications", &p).await?;
            prefs.set(Some(saved));
            ctx().ok("Notification settings saved");
            Ok(())
        });
    };
    view! {
        <div class="card" id="notifications">
            <h3>"Notifications"</h3>
            <p class="muted sm">"You're always notified in Codex (the bell and your Inbox). Choose what also comes by email. To follow a page, use Watch in its … menu; starring or commenting on a page follows it too."</p>
            {move || prefs.get().map(|p| {
                let (p1, p2) = (p.clone(), p.clone());
                view! {
                    {(!p.email_available).then(|| view! {
                        <div class="callout info sm"><span>"✉️"</span><div>"This server isn't set up to send email yet, so these take effect once an admin configures it (CODEX_SMTP_URL)."</div></div>
                    })}
                    <label class="row gap check-row">
                        <input type="checkbox" prop:checked=p.email_mentions on:change=move |ev| {
                            let mut n = p1.clone();
                            n.email_mentions = event_target_checked(&ev);
                            save(n);
                        }/>
                        <span>"Email me right away about mentions, replies, follow-ups assigned to me and access requests"</span>
                    </label>
                    <label class="row gap">
                        <span class="grow">"Daily email digest of unread notifications"</span>
                        <select class="input sm" prop:value=p.digest.clone() on:change=move |ev| {
                            let mut n = p2.clone();
                            n.digest = event_target_value(&ev);
                            save(n);
                        }>
                            <option value="off">"Off"</option>
                            <option value="daily">"Daily"</option>
                        </select>
                    </label>
                    <div class="muted xs">{format!("Emails go to {}", p.email)}</div>
                }
            })}
        </div>
    }
}

/// Text size and motion, remembered on this device.
#[component]
fn TextSize() -> impl IntoView {
    let size = RwSignal::new(api::store_get("codex.textsize").unwrap_or_else(|| "md".into()));
    let calm = RwSignal::new(api::store_get("codex.motion").as_deref() == Some("reduce"));
    let sizes = [("sm", "Small"), ("md", "Default"), ("lg", "Large"), ("xl", "Larger")];
    view! {
        <div class="field">
            <span class="label-sm" id="text-size-label">"Text size"</span>
            <div class="seg" role="group" aria-labelledby="text-size-label">
                {sizes.into_iter().map(|(k, l)| view! {
                    <button class:active=move || size.get() == k aria-pressed=move || (size.get() == k).to_string()
                        style=format!("font-size:{}", match k { "sm" => "12px", "lg" => "15px", "xl" => "16.5px", _ => "13.5px" })
                        on:click=move |_| { size.set(k.into()); api::store_set("codex.textsize", k); apply_display_prefs(); }>{l}</button>
                }).collect_view()}
            </div>
        </div>
        <label class="toggle-row"><span class="grow">"Reduce motion"<span class="muted xs block">"Turn off animations, also when your device doesn't ask for it."</span></span>
            <label class="switch"><input type="checkbox" prop:checked=move || calm.get() on:change=move |_| {
                let on = !calm.get_untracked();
                calm.set(on);
                if on { api::store_set("codex.motion", "reduce") } else { api::store_del("codex.motion") }
                apply_display_prefs();
            }/><span></span></label></label>
    }
}

/// Put the saved text size and motion preference on the page.
pub fn apply_display_prefs() {
    if let Some(el) = document().document_element() {
        let size = api::store_get("codex.textsize").unwrap_or_else(|| "md".into());
        let _ = el.set_attribute("data-text", &size);
        match api::store_get("codex.motion").as_deref() {
            Some("reduce") => { let _ = el.set_attribute("data-motion", "reduce"); }
            _ => { let _ = el.remove_attribute("data-motion"); }
        }
    }
}

/// How to add Codex to Claude as a custom connector, and the assistants already connected.
#[component]
fn ConnectClaude() -> impl IntoView {
    let info = RwSignal::new(None::<serde_json::Value>);
    let list = RwSignal::new(Vec::<serde_json::Value>::new());
    let load = move || {
        leptos::task::spawn_local(async move {
            if let Ok(v) = api::get::<serde_json::Value>("/api/me/connector").await {
                let _ = info.try_set(Some(v));
            }
            if let Ok(v) = api::get::<Vec<serde_json::Value>>("/api/me/connections").await {
                let _ = list.try_set(v);
            }
        });
    };
    load();
    let disconnect = move |id: String, name: String| {
        spawn(async move {
            let _: serde_json::Value = api::del(&format!("/api/me/connections/{id}")).await?;
            ctx().ok(format!("Disconnected {name}"));
            load();
            Ok(())
        });
    };
    view! {
        <div class="card" id="connectors">
            <h3><Icon name="zap"/>" Connect to Claude"</h3>
            {move || info.get().map(|v| {
                let url = v["url"].as_str().unwrap_or("").to_string();
                let url2 = url.clone();
                let local = url.contains("://localhost") || url.contains("://127.0.0.1") || url.starts_with("http://");
                if !v["enabled"].as_bool().unwrap_or(true) {
                    return view! { <p class="muted sm">"Your administrator has turned off AI connectors."</p> }.into_any();
                }
                view! {
                    <p class="muted sm">"Let Claude search, read and write your Codex pages, with your access. In Claude, open "<b>"Settings → Connectors → Add custom connector"</b>", paste this address and sign in when asked:"</p>
                    <div class="row gap">
                        <input class="input mono grow" readonly=true prop:value=url aria-label="Connector address"/>
                        <button class="btn sm" on:click=move |_| { copy_text(&url2); ctx().ok("Address copied"); }>"Copy"</button>
                    </div>
                    {local.then(|| view! { <p class="callout warning sm"><span>"⚠️"</span><span>"Claude connects from the internet, so this server must be reachable at a public https address on port 443. Set CODEX_PUBLIC_URL to that address."</span></p> })}
                    <p class="muted xs">"Prefer an API key? Choose “API key” in Claude and paste one of your API tokens (above) to send as Authorization: Bearer."</p>
                }.into_any()
            })}
            <div class="label-sm">"Connected apps"</div>
            {move || {
                let l = list.get();
                if l.is_empty() {
                    return view! { <p class="muted sm">"Nothing connected yet."</p> }.into_any();
                }
                view! {
                    <div class="list">
                        {l.into_iter().map(|c| {
                            let id = c["id"].as_str().unwrap_or("").to_string();
                            let name = c["name"].as_str().unwrap_or("AI assistant").to_string();
                            let n2 = name.clone();
                            let write = c["scope"].as_str().unwrap_or("").contains("codex:write");
                            let used = c["last_used_at"].as_i64().unwrap_or(0);
                            view! {
                                <div class="list-row">
                                    <Icon name="zap" size=14/>
                                    <b>{name.clone()}</b>
                                    <span class="chip xs">{if write { "Read & write" } else { "Read only" }}</span>
                                    <span class="grow muted xs">{format!("connected {}{}", ago(c["created_at"].as_i64().unwrap_or(0)), if used > 0 { format!(" · last used {}", ago(used)) } else { String::new() })}</span>
                                    <button class="btn xs ghost danger" on:click=move |_| disconnect(id.clone(), n2.clone())>"Disconnect"</button>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }.into_any()
            }}
        </div>
    }
}
