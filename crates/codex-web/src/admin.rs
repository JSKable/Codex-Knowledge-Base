//! Organization administration: people & roles, security (IP allowlist, data residency,
//! sharing policy), identity (OIDC SSO, SCIM), tamper-evident audit log, break-glass log,
//! integrations, release rings and backups.

use crate::{api, icons::Icon, shell::Avatar, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::{json, Value};

#[component]
pub fn Admin(tab: String) -> impl IntoView {
    let c = ctx();
    if !c.me().is_admin() {
        return view! { <div class="page-wrap"><div class="empty">"Organization admins only."</div></div> }.into_any();
    }
    let tabs = [
        ("users", "users", "People"),
        ("security", "shield", "Security"),
        ("identity", "key", "Identity & SSO"),
        ("audit", "list", "Audit log"),
        ("breakglass", "lock", "Break-glass"),
        ("integrations", "link", "Integrations"),
        ("rings", "activity", "Release rings"),
        ("backups", "archive", "Backups"),
    ];
    let cur = tab.clone();
    let title = tabs.iter().find(|t| t.0 == tab.as_str()).map(|t| t.2).unwrap_or("People");
    view! {
        <div class="page-wrap wide admin-page">
            <h1>"Admin"</h1>
            <div class="admin-layout">
                <nav class="admin-nav" aria-label="Admin sections">
                    {tabs.into_iter().map(|(k, i, l)| {
                        let on = cur == k || (k == "users" && !tabs_has(&cur));
                        view! { <a class:active=on aria-current=on.then_some("page") href=format!("#/admin/{k}")><Icon name=i size=15/><span>{l}</span></a> }
                    }).collect_view()}
                </nav>
                <section class="admin-main" aria-label=title>
                    <h2 class="admin-title">{title}</h2>
                    {match tab.as_str() {
                        "security" => view! { <Security/> }.into_any(),
                        "identity" => view! { <Identity/> }.into_any(),
                        "audit" => view! { <Audit/> }.into_any(),
                        "breakglass" => view! { <BreakGlassLog/> }.into_any(),
                        "integrations" => view! { <Integrations/> }.into_any(),
                        "rings" => view! { <Rings/> }.into_any(),
                        "backups" => view! { <Backups/> }.into_any(),
                        _ => view! { <Users/> }.into_any(),
                    }}
                </section>
            </div>
        </div>
    }
    .into_any()
}

fn tabs_has(t: &str) -> bool {
    ["users", "security", "identity", "audit", "breakglass", "integrations", "rings", "backups"].contains(&t)
}

fn load_users(list: RwSignal<Option<Vec<AdminUserRow>>>) {
    leptos::task::spawn_local(async move {
        match api::get::<Vec<AdminUserRow>>("/api/admin/users").await {
            Ok(u) => list.set(Some(u)),
            Err(e) => ctx().err(e),
        }
    });
}

fn update_user(id: String, body: Value, list: RwSignal<Option<Vec<AdminUserRow>>>) {
    spawn(async move {
        let _: User = api::put(&format!("/api/admin/users/{id}"), &body).await?;
        load_users(list);
        if let Ok(u) = api::get::<Vec<User>>("/api/users").await {
            ctx().users.set(u);
        }
        Ok(())
    });
}

#[component]
fn Users() -> impl IntoView {
    let list = RwSignal::new(None::<Vec<AdminUserRow>>);
    load_users(list);
    let q = RwSignal::new(String::new());
    let sort = RwSignal::new("name".to_string());
    let picked = RwSignal::new(Vec::<String>::new());
    let ask = RwSignal::new(None::<crate::confirm::Ask>);
    let inviting = RwSignal::new(false);
    let email = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let role = RwSignal::new("member".to_string());
    let password = RwSignal::new(String::new());
    let temp = RwSignal::new(None::<(String, String)>);
    let invite = move |_| {
        let pw = password.get_untracked();
        if !pw.is_empty() && pw.len() < 8 {
            ctx().err("Password must be at least 8 characters");
            return;
        }
        let body = json!({ "email": email.get_untracked(), "name": name.get_untracked(), "role": role.get_untracked(), "password": (!pw.is_empty()).then_some(pw) });
        spawn(async move {
            let r: Value = api::post("/api/admin/users", &body).await?;
            temp.set(Some((r["user"]["email"].as_str().unwrap_or("").to_string(), r["temporary_password"].as_str().unwrap_or("").to_string())));
            email.set(String::new());
            name.set(String::new());
            password.set(String::new());
            inviting.set(false);
            load_users(list);
            Ok(())
        });
    };
    let me = ctx().me().id;
    let me2 = StoredValue::new(me.clone());
    let shown = Memo::new(move |_| {
        let f = q.get().to_lowercase();
        let mut v: Vec<AdminUserRow> = list
            .get()
            .unwrap_or_default()
            .into_iter()
            .filter(|u| f.is_empty() || u.user.name.to_lowercase().contains(&f) || u.user.email.to_lowercase().contains(&f) || u.user.role == f)
            .collect();
        match sort.get().as_str() {
            "active" => v.sort_by_key(|u| std::cmp::Reverse(u.last_seen.unwrap_or(0))),
            "inactive" => v.sort_by_key(|u| u.last_seen.unwrap_or(0)),
            "role" => v.sort_by(|a, b| (role_rank(&a.user.role), a.user.name.to_lowercase()).cmp(&(role_rank(&b.user.role), b.user.name.to_lowercase()))),
            _ => v.sort_by_key(|u| u.user.name.to_lowercase()),
        }
        v
    });
    // apply one change to everyone ticked (never to yourself)
    let bulk = move |body: Value| {
        let ids: Vec<String> = picked.get_untracked().into_iter().filter(|i| *i != me2.get_value()).collect();
        let n = ids.len();
        spawn(async move {
            for id in ids {
                let _: User = api::put(&format!("/api/admin/users/{id}"), &body).await?;
            }
            picked.set(vec![]);
            load_users(list);
            if let Ok(u) = api::get::<Vec<User>>("/api/users").await {
                ctx().users.set(u);
            }
            ctx().ok(format!("Updated {n} {}", if n == 1 { "person" } else { "people" }));
            Ok(())
        });
    };
    let deactivate = move |id: String, name: String, email: String| {
        ask.set(Some(crate::confirm::Ask {
            title: format!("Deactivate {name}?"),
            body: format!("{name} is signed out everywhere and can't sign in until reactivated. Their pages and comments stay."),
            phrase: email,
            action: "Deactivate".into(),
            run: Callback::new(move |_| update_user(id.clone(), json!({ "disabled": true }), list)),
        }));
    };
    let all_ticked = move || {
        let s = shown.get();
        !s.is_empty() && s.iter().all(|u| picked.with(|p| p.contains(&u.user.id)))
    };
    view! {
        <div class="row gap wrap">
            <div class="search-mini grow"><Icon name="search" size=14/><input placeholder="Search people by name, email or role…" aria-label="Search people" prop:value=move || q.get() on:input=move |ev| q.set(event_target_value(&ev))/></div>
            <select class="input sm" aria-label="Sort people" on:change=move |ev| sort.set(event_target_value(&ev))>
                <option value="name">"Sort: name"</option>
                <option value="role">"Sort: role"</option>
                <option value="active">"Sort: recently active"</option>
                <option value="inactive">"Sort: least active"</option>
            </select>
            <button class="btn primary sm" on:click=move |_| inviting.set(true)><Icon name="plus" size=14/>"Add person"</button>
        </div>
        {move || temp.get().map(|(e, p)| { let p2 = p.clone(); view! {
            <div class="callout success"><span>"✅"</span><div>"Temporary password for "<b>{e}</b>": "<code>{p}</code>" Share it privately; they can change it in Settings."</div>
                <button class="btn xs" on:click=move |_| { copy_text(&p2); ctx().ok("Password copied"); }>"Copy"</button>
                <button class="icon-btn" aria-label="Dismiss" on:click=move |_| temp.set(None)><Icon name="x" size=14/></button></div>
        } })}
        <Show when=move || inviting.get()>
            <div class="card row gap wrap">
                <input class="input" placeholder="Name" aria-label="Name" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/>
                <input class="input grow" placeholder="email@company.com" aria-label="Email" prop:value=move || email.get() on:input=move |ev| email.set(event_target_value(&ev))/>
                <input class="input" type="password" autocomplete="new-password" aria-label="Password" placeholder="Password (blank = generate)" prop:value=move || password.get() on:input=move |ev| password.set(event_target_value(&ev))/>
                <select class="input" aria-label="Role" on:change=move |ev| role.set(event_target_value(&ev))>
                    <option value="member">"Member"</option>
                    <option value="guest">"Guest (only spaces they're added to)"</option>
                    <option value="admin">"Admin"</option>
                </select>
                <button class="btn primary" on:click=invite>"Create account"</button>
                <button class="btn ghost" on:click=move |_| inviting.set(false)>"Cancel"</button>
            </div>
        </Show>
        <Show when=move || !picked.get().is_empty()>
            <div class="selection-bar" role="toolbar" aria-label="Change the selected people">
                <b>{move || format!("{} selected", picked.get().len())}</b>
                <select class="input sm" aria-label="Set role" on:change=move |ev| { let v = event_target_value(&ev); if !v.is_empty() { bulk(json!({ "role": v })); } }>
                    <option value="">"Set role…"</option>
                    <option value="admin">"Admin"</option>
                    <option value="member">"Member"</option>
                    <option value="guest">"Guest"</option>
                </select>
                <select class="input sm" aria-label="Set release ring" on:change=move |ev| { let v = event_target_value(&ev); if !v.is_empty() { bulk(json!({ "ring": v })); } }>
                    <option value="">"Set release ring…"</option>
                    {["stable", "preview", "canary"].into_iter().map(|r| view! { <option value=r>{r}</option> }).collect_view()}
                </select>
                <button class="btn xs ghost danger" on:click=move |_| {
                    let n = picked.get_untracked().len();
                    ask.set(Some(crate::confirm::Ask {
                        title: format!("Deactivate {n} {}?", if n == 1 { "person" } else { "people" }),
                        body: "They're signed out everywhere and can't sign in until reactivated. Their pages and comments stay.".into(),
                        phrase: "deactivate".into(),
                        action: "Deactivate".into(),
                        run: Callback::new(move |_| bulk(json!({ "disabled": true }))),
                    }));
                }>"Deactivate"</button>
                <div class="grow"></div>
                <button class="btn xs ghost" on:click=move |_| picked.set(vec![])>"Clear"</button>
            </div>
        </Show>
        <table class="data-table">
            <thead><tr>
                <th class="check-col"><input type="checkbox" aria-label="Select everyone shown" prop:checked=all_ticked on:change=move |_| {
                    if all_ticked() { picked.set(vec![]); } else { picked.set(shown.get_untracked().into_iter().map(|u| u.user.id).filter(|i| *i != ctx().me().id).collect()); }
                }/></th>
                <th>"Person"</th><th>"Role"</th><th>"Release ring"</th><th>"Last active"</th><th>"Source"</th><th><span class="sr-only">"Actions"</span></th>
            </tr></thead>
            <tbody>
                {move || {
                    let rows = shown.get();
                    if rows.is_empty() && list.get().is_some() {
                        return view! { <tr><td colspan="7" class="muted center">"No one matches that search."</td></tr> }.into_any();
                    }
                    rows.into_iter().map(|u| {
                        let id = u.user.id.clone();
                        let (id2, id3, id4) = (id.clone(), id.clone(), id.clone());
                        let is_me = u.user.id == me;
                        let disabled = u.user.disabled;
                        let (nm, em) = (u.user.name.clone(), u.user.email.clone());
                        view! {
                            <tr class:muted=disabled class:ticked={ let id = id4.clone(); move || picked.with(|p| p.contains(&id)) }>
                                <td class="check-col">{(!is_me).then(|| { let id = id4.clone(); let id2 = id4.clone(); view! {
                                    <input type="checkbox" aria-label=format!("Select {}", u.user.name) prop:checked=move || picked.with(|p| p.contains(&id))
                                        on:change=move |_| picked.update(|p| if let Some(i) = p.iter().position(|x| *x == id2) { p.remove(i); } else { p.push(id2.clone()); })/>
                                } })}</td>
                                <td><div class="row gap"><Avatar name=u.user.name.clone() color=u.user.color.clone() size=28/><div><div>{u.user.name.clone()}{is_me.then(|| " (you)")}</div><div class="muted xs">{u.user.email.clone()}</div></div></div></td>
                                <td>
                                    <select class="input sm" aria-label="Role" disabled=is_me on:change=move |ev| update_user(id.clone(), json!({ "role": event_target_value(&ev) }), list)>
                                        {["admin", "member", "guest"].into_iter().map(|r| view! { <option value=r selected=u.user.role == r>{r}</option> }).collect_view()}
                                    </select>
                                </td>
                                <td>
                                    <select class="input sm" aria-label="Release ring" on:change=move |ev| update_user(id2.clone(), json!({ "ring": event_target_value(&ev) }), list)>
                                        {["stable", "preview", "canary"].into_iter().map(|r| view! { <option value=r selected=u.user.ring == r>{r}</option> }).collect_view()}
                                    </select>
                                </td>
                                <td class="muted xs">{u.last_seen.filter(|t| *t > 0).map(ago).unwrap_or_else(|| "never".into())}</td>
                                <td>{if u.provisioned { view! { <span class="chip xs">"SCIM / SSO"</span> }.into_any() } else { view! { <span class="muted xs">"Local"</span> }.into_any() }}</td>
                                <td class="nowrap">
                                    {(!is_me && !u.provisioned && !disabled).then(|| {
                                        let (rid, name) = (u.user.id.clone(), u.user.name.clone());
                                        view! {
                                            <button class="btn xs ghost" on:click=move |_| {
                                                if !confirm(&format!("Give {name} a new temporary password? They'll be signed out everywhere.")) { return; }
                                                let rid = rid.clone();
                                                spawn(async move {
                                                    let r: Value = api::post(&format!("/api/admin/users/{rid}/reset-password"), &json!({})).await?;
                                                    temp.set(Some((r["email"].as_str().unwrap_or("").to_string(), r["temporary_password"].as_str().unwrap_or("").to_string())));
                                                    Ok(())
                                                });
                                            }>"Reset password"</button>
                                        }
                                    })}
                                    {(!is_me).then(|| if disabled {
                                        view! { <button class="btn xs" on:click=move |_| update_user(id3.clone(), json!({ "disabled": false }), list)>"Reactivate"</button> }.into_any()
                                    } else {
                                        view! { <button class="btn xs ghost danger" on:click=move |_| deactivate(id3.clone(), nm.clone(), em.clone())>"Deactivate"</button> }.into_any()
                                    })}
                                </td>
                            </tr>
                        }
                    }).collect_view().into_any()
                }}
            </tbody>
        </table>
        <crate::confirm::ConfirmHost ask=ask/>
    }
}

fn role_rank(r: &str) -> u8 {
    match r {
        "admin" => 0,
        "member" => 1,
        _ => 2,
    }
}

fn use_settings() -> (RwSignal<Option<OrgSettings>>, Callback<OrgSettings>) {
    let s = RwSignal::new(None::<OrgSettings>);
    leptos::task::spawn_local(async move {
        match api::get::<OrgSettings>("/api/admin/settings").await {
            Ok(v) => s.set(Some(v)),
            Err(e) => ctx().err(e),
        }
    });
    let save = Callback::new(move |v: OrgSettings| {
        spawn(async move {
            let r: OrgSettings = api::put("/api/admin/settings", &v).await?;
            s.set(Some(r));
            ctx().ok("Settings saved");
            if let Ok(info) = api::get::<ServerInfo>("/api/info").await {
                ctx().info.set(info);
            }
            Ok(())
        });
    });
    (s, save)
}

#[component]
fn Security() -> impl IntoView {
    let (s, save) = use_settings();
    let allow = RwSignal::new(String::new());
    Effect::new(move |_| {
        if let Some(v) = s.get() {
            allow.set(v.ip_allowlist.join("\n"));
        }
    });
    view! {
        {move || s.get().map(|v| {
            let v1 = v.clone();
            let v2 = v.clone();
            let v3 = v.clone();
            let v4 = v.clone();
            let v5 = v.clone();
            let v6 = v.clone();
            let v7 = v.clone();
            let v8 = v.clone();
            view! {
                <div class="settings-grid">
                    <div class="card">
                        <h3>"Organization"</h3>
                        <label class="field">"Name"<input class="input" prop:value=v.org_name.clone() on:change=move |ev| { let mut x = v1.clone(); x.org_name = event_target_value(&ev); save.run(x); }/></label>
                    </div>
                    <div class="card">
                        <h3><Icon name="shield"/>" IP allowlist"</h3>
                        <p class="muted sm">"One IP or CIDR range per line (IPv4/IPv6). Leave empty to allow all. Applies to every API, WebSocket and share-link request; you cannot save a list that excludes your current address."</p>
                        <textarea class="input mono" rows="5" placeholder="203.0.113.0/24\n2001:db8::/32" prop:value=move || allow.get() on:input=move |ev| allow.set(event_target_value(&ev))></textarea>
                        <button class="btn primary sm" on:click=move |_| { let mut x = v2.clone(); x.ip_allowlist = allow.get_untracked().lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(); save.run(x); }>"Save allowlist"</button>
                    </div>
                    <div class="card">
                        <h3><Icon name="globe"/>" Data residency"</h3>
                        <p class="muted sm">"Each space stores its uploads and media in a region. New spaces default to:"</p>
                        <select class="input" on:change=move |ev| { let mut x = v3.clone(); x.default_region = event_target_value(&ev); save.run(x); }>
                            {v.regions.iter().map(|r| view! { <option value=r.clone() selected=*r == v.default_region>{region_label(r)}</option> }).collect_view()}
                        </select>
                        <p class="muted xs">"Change a specific space's region in its settings. Existing files stay where they were written."</p>
                    </div>
                    <div class="card">
                        <h3><Icon name="link"/>" Sharing policy"</h3>
                        <label class="toggle-row"><span class="grow">"Allow public links (anonymous read)"</span>
                            <label class="switch"><input type="checkbox" prop:checked=v.public_links_enabled on:change=move |_| { let mut x = v4.clone(); x.public_links_enabled = !x.public_links_enabled; save.run(x); }/><span></span></label></label>
                        <label class="field">"Maximum public link lifetime (days)"
                            <input class="input" type="number" min="1" prop:value=v.public_link_max_days.to_string() on:change=move |ev| { let mut x = v5.clone(); x.public_link_max_days = event_target_value(&ev).parse().unwrap_or(30); save.run(x); }/></label>
                        <label class="toggle-row"><span class="grow">"Allow guest accounts"</span>
                            <label class="switch"><input type="checkbox" prop:checked=v.guest_access_enabled on:change=move |_| { let mut x = v6.clone(); x.guest_access_enabled = !x.guest_access_enabled; save.run(x); }/><span></span></label></label>
                    </div>
                    <SampleContent/>
                    <div class="card">
                        <h3><Icon name="sparkles"/>" AI features"</h3>
                        <p class="muted sm">"Ask AI, page summaries, AI drafting and rewriting, AI summary columns in databases, and natural-language automation rules. When off, these are hidden for everyone and the server refuses AI requests."</p>
                        <label class="toggle-row"><span class="grow">"Enable AI features"</span>
                            <label class="switch"><input type="checkbox" prop:checked=v.ai_enabled on:change=move |_| { let mut x = v7.clone(); x.ai_enabled = !x.ai_enabled; save.run(x); }/><span></span></label></label>
                        <AiFeedbackSummary/>
                    </div>
                    <div class="card">
                        <h3><Icon name="zap"/>" AI connectors"</h3>
                        <p class="muted sm">"Let people connect Claude and other AI assistants to Codex (Model Context Protocol at "<code>"/mcp"</code>"). An assistant acts as the person who connected it, with exactly their access. When off, connections stop working and no new ones can be made."</p>
                        <label class="toggle-row"><span class="grow">"Allow AI connectors"</span>
                            <label class="switch"><input type="checkbox" prop:checked=v.connectors_enabled on:change=move |_| { let mut x = v8.clone(); x.connectors_enabled = !x.connectors_enabled; save.run(x); }/><span></span></label></label>
                    </div>
                </div>
            }
        })}
    }
}

fn region_label(r: &str) -> String {
    match r {
        "us" => "🇺🇸 United States (us)".into(),
        "eu" => "🇪🇺 European Union (eu)".into(),
        "apac" => "🌏 Asia-Pacific (apac)".into(),
        other => other.to_string(),
    }
}

#[component]
fn Identity() -> impl IntoView {
    let (s, save) = use_settings();
    let scim = RwSignal::new(None::<(String, String)>);
    let issuer = RwSignal::new(String::new());
    let client_id = RwSignal::new(String::new());
    let secret = RwSignal::new(String::new());
    Effect::new(move |_| {
        if let Some(v) = s.get() {
            issuer.set(v.oidc_issuer.clone());
            client_id.set(v.oidc_client_id.clone());
            secret.set(v.oidc_client_secret.clone());
        }
    });
    let rotate = move |_| {
        if !confirm("Generate a new SCIM token? The previous token stops working immediately.") {
            return;
        }
        spawn(async move {
            let r: Value = api::post("/api/admin/scim-token", &json!({})).await?;
            scim.set(Some((r["token"].as_str().unwrap_or("").into(), r["base_url"].as_str().unwrap_or("").into())));
            Ok(())
        });
    };
    view! {
        {move || s.get().map(|v| {
            let v1 = v.clone();
            let v2 = v.clone();
            let callback = format!("{}/api/auth/sso/callback", origin());
            view! {
                <div class="settings-grid">
                    <div class="card">
                        <h3><Icon name="key"/>" Single sign-on (OpenID Connect)"</h3>
                        <p class="muted sm">"Works with Okta, Microsoft Entra ID, Google Workspace, Auth0, Keycloak and any OIDC provider. People are created just-in-time on first sign-in."</p>
                        <label class="field">"Issuer URL"<input class="input" placeholder="https://login.example.com" prop:value=move || issuer.get() on:input=move |ev| issuer.set(event_target_value(&ev))/></label>
                        <label class="field">"Client ID"<input class="input" prop:value=move || client_id.get() on:input=move |ev| client_id.set(event_target_value(&ev))/></label>
                        <label class="field">"Client secret"<input class="input" type="password" prop:value=move || secret.get() on:input=move |ev| secret.set(event_target_value(&ev))/></label>
                        <label class="field">"Redirect URI (register this with your provider)"<input class="input mono" readonly=true prop:value=callback/></label>
                        <label class="toggle-row"><span class="grow">"Require SSO for everyone except admins"</span>
                            <label class="switch"><input type="checkbox" prop:checked=v.sso_enforced on:change=move |_| { let mut x = v1.clone(); x.sso_enforced = !x.sso_enforced; save.run(x); }/><span></span></label></label>
                        <button class="btn primary sm" on:click=move |_| {
                            let mut x = v2.clone();
                            x.oidc_issuer = issuer.get_untracked();
                            x.oidc_client_id = client_id.get_untracked();
                            x.oidc_client_secret = secret.get_untracked();
                            save.run(x);
                        }>"Save SSO settings"</button>
                        <p class="muted xs">"SAML 2.0 is not built in; connect SAML-only providers through an OIDC bridge (most IdPs offer OIDC natively)."</p>
                    </div>
                    <div class="card">
                        <h3><Icon name="users"/>" SCIM 2.0 provisioning"</h3>
                        <p class="muted sm">"Automatically create, update and deactivate people from your identity provider."</p>
                        <div class="row gap"><span class="grow">"Status"</span>{if v.scim_enabled { view! { <span class="chip ok">"Enabled"</span> }.into_any() } else { view! { <span class="chip">"Not configured"</span> }.into_any() }}</div>
                        <button class="btn sm" on:click=rotate><Icon name="refresh" size=14/>{if v.scim_enabled { "Rotate token" } else { "Generate token" }}</button>
                        {move || scim.get().map(|(t, u)| view! {
                            <div class="callout warning"><span>"🔑"</span><div>
                                <div>"Copy this token now — it won't be shown again."</div>
                                <label class="field">"SCIM base URL"<input class="input mono" readonly=true prop:value=u/></label>
                                <label class="field">"Bearer token"<input class="input mono" readonly=true prop:value=t/></label>
                            </div></div>
                        })}
                    </div>
                </div>
            }
        })}
    }
}

#[component]
fn Audit() -> impl IntoView {
    let c = ctx();
    let q = RwSignal::new(String::new());
    let actor = RwSignal::new(String::new());
    let action = RwSignal::new(String::new());
    let days = RwSignal::new(String::new());
    let actions = RwSignal::new(Vec::<String>::new());
    let entries = RwSignal::new(None::<Vec<AuditEntry>>);
    let verify = RwSignal::new(None::<AuditVerify>);
    leptos::task::spawn_local(async move {
        if let Ok(a) = api::get::<Vec<String>>("/api/admin/audit/actions").await {
            actions.set(a);
        }
    });
    Effect::new(move |_| {
        let url = format!("/api/admin/audit?q={}&actor={}&action={}&days={}&limit=500", api::enc(&q.get()), api::enc(&actor.get()), api::enc(&action.get()), days.get());
        leptos::task::spawn_local(async move {
            match api::get::<Vec<AuditEntry>>(&url).await {
                Ok(e) => {
                    let _ = entries.try_set(Some(e));
                }
                Err(e) => ctx().err(e),
            }
        });
    });
    let run_verify = move |_| {
        spawn(async move {
            let v: AuditVerify = api::get("/api/admin/audit/verify").await?;
            verify.set(Some(v));
            Ok(())
        });
    };
    let export = move |_| {
        let list = entries.get_untracked().unwrap_or_default();
        let mut csv = String::from("id,at,actor,action,target,detail,ip,hash\n");
        for e in list {
            csv.push_str(&format!("{},{},\"{}\",{},{},\"{}\",{},{}\n", e.id, e.at, e.actor.replace('"', "'"), e.action, e.target, e.detail.replace('"', "'"), e.ip, e.hash));
        }
        crate::page::download("codex-audit-log.csv", &csv, "text/csv");
    };
    // group actions by their area ("page.delete" → "page") for a shorter menu
    let areas = Memo::new(move |_| {
        let mut a: Vec<String> = actions.get().iter().map(|x| x.split('.').next().unwrap_or("").to_string()).collect();
        a.dedup();
        a
    });
    let filtered = move || !actor.get().is_empty() || !action.get().is_empty() || !days.get().is_empty() || !q.get().is_empty();
    view! {
        <div class="row gap wrap">
            <div class="search-mini grow"><Icon name="search" size=14/><input placeholder="Search action, person, target…" aria-label="Search the audit log" prop:value=move || q.get() on:change=move |ev| q.set(event_target_value(&ev))/></div>
            <select class="input sm" aria-label="Who" prop:value=move || actor.get() on:change=move |ev| actor.set(event_target_value(&ev))>
                <option value="">"Anyone"</option>
                {move || c.users.get().into_iter().map(|u| view! { <option value=u.id.clone()>{u.name.clone()}</option> }).collect_view()}
            </select>
            <select class="input sm" aria-label="Action" prop:value=move || action.get() on:change=move |ev| action.set(event_target_value(&ev))>
                <option value="">"Any action"</option>
                {move || areas.get().into_iter().map(|a| {
                    let inner: Vec<String> = actions.get().into_iter().filter(|x| x.split('.').next() == Some(a.as_str())).collect();
                    view! {
                        <optgroup label=a.clone()>
                            <option value=format!("{a}.")>{format!("All {a} actions")}</option>
                            {inner.into_iter().map(|x| view! { <option value=x.clone()>{x.clone()}</option> }).collect_view()}
                        </optgroup>
                    }
                }).collect_view()}
            </select>
            <select class="input sm" aria-label="When" prop:value=move || days.get() on:change=move |ev| days.set(event_target_value(&ev))>
                <option value="">"Any time"</option>
                <option value="1">"Past day"</option>
                <option value="7">"Past week"</option>
                <option value="30">"Past month"</option>
                <option value="90">"Past 90 days"</option>
            </select>
            <Show when=filtered>
                <button class="btn xs ghost" on:click=move |_| { q.set(String::new()); actor.set(String::new()); action.set(String::new()); days.set(String::new()); }>"Clear filters"</button>
            </Show>
            <button class="btn sm" on:click=run_verify><Icon name="shield" size=14/>"Verify integrity"</button>
            <button class="btn sm ghost" on:click=export>"Export CSV"</button>
        </div>
        {move || verify.get().map(|v| if v.ok {
            view! { <div class="callout success"><span>"🛡️"</span><div>{format!("Hash chain intact — all {} entries verified. No record has been altered or removed.", v.entries)}</div></div> }.into_any()
        } else {
            view! { <div class="callout danger"><span>"🚨"</span><div>{format!("Tampering detected: the chain breaks at entry #{}. Records from that point cannot be trusted.", v.first_bad.unwrap_or(0))}</div></div> }.into_any()
        })}
        <p class="muted xs">{move || format!("{} entries shown. ", entries.get().map(|e| e.len()).unwrap_or(0))}"Each entry stores SHA-256(previous hash + entry), forming an append-only chain: editing or deleting any record breaks verification for everything after it."</p>
        <table class="data-table">
            <thead><tr><th>"When"</th><th>"Who"</th><th>"Action"</th><th>"Target"</th><th>"Detail"</th><th>"IP"</th><th>"Hash"</th></tr></thead>
            <tbody>
                {move || match entries.get() {
                    None => view! { <tr><td colspan="7"><div class="skeleton-rows"><div></div><div></div><div></div></div></td></tr> }.into_any(),
                    Some(e) if e.is_empty() => view! { <tr><td colspan="7" class="muted center">"Nothing in the log matches these filters."</td></tr> }.into_any(),
                    Some(e) => e.into_iter().map(|e| view! {
                        <tr class:alert=e.action.starts_with("breakglass")>
                            <td class="nowrap xs" title=fmt_date(e.at)>{ago(e.at)}</td>
                            <td>{e.actor.clone()}</td>
                            <td><code>{e.action.clone()}</code></td>
                            <td class="xs truncate">{e.target.clone()}</td>
                            <td class="xs">{e.detail.clone()}</td>
                            <td class="xs muted">{e.ip.clone()}</td>
                            <td class="xs muted mono" title=e.hash.clone()>{e.hash.chars().take(10).collect::<String>()}</td>
                        </tr>
                    }).collect_view().into_any(),
                }}
            </tbody>
        </table>
    }
}

#[component]
fn BreakGlassLog() -> impl IntoView {
    let list = RwSignal::new(None::<Vec<Elevation>>);
    leptos::task::spawn_local(async move {
        list.set(Some(api::get("/api/admin/elevations").await.unwrap_or_default()));
    });
    view! {
        <div class="callout info"><span>"🔐"</span><div>"Admins can request temporary (1 hour) access to restricted pages. Each request needs a written justification, notifies the page author and editors, and is recorded in the audit log."</div></div>
        <table class="data-table">
            <thead><tr><th>"When"</th><th>"Admin"</th><th>"Page"</th><th>"Justification"</th><th>"Expires"</th></tr></thead>
            <tbody>
                {move || match list.get() {
                    None => view! { <tr><td colspan="5"><Skeleton kind="table" rows=3/></td></tr> }.into_any(),
                    Some(l) if l.is_empty() => view! { <tr><td colspan="5" class="muted">"No break-glass access has been used."</td></tr> }.into_any(),
                    Some(l) => l.into_iter().map(|e| {
                        let active = e.expires_at > now_ms();
                        view! {
                            <tr>
                                <td class="nowrap xs">{fmt_date(e.granted_at)}</td>
                                <td>{e.user_name.clone()}</td>
                                <td><a href=format!("#/page/{}", e.page_id)>{e.page_title.clone()}</a></td>
                                <td class="sm">{e.justification.clone()}</td>
                                <td>{if active { view! { <span class="chip danger xs">"Active"</span> }.into_any() } else { view! { <span class="muted xs">{fmt_date(e.expires_at)}</span> }.into_any() }}</td>
                            </tr>
                        }
                    }).collect_view().into_any(),
                }}
            </tbody>
        </table>
    }
}

#[component]
fn Integrations() -> impl IntoView {
    let list = RwSignal::new(Vec::<Integration>::new());
    let rev = RwSignal::new(0u32);
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("jira".to_string());
    let url = RwSignal::new(String::new());
    Effect::new(move |_| {
        rev.track();
        leptos::task::spawn_local(async move {
            list.set(api::get("/api/integrations").await.unwrap_or_default());
        });
    });
    let add = move |_| {
        let i = Integration { name: name.get_untracked(), kind: kind.get_untracked(), url: url.get_untracked(), ..Default::default() };
        spawn(async move {
            let _: Integration = api::post("/api/integrations", &i).await?;
            name.set(String::new());
            url.set(String::new());
            rev.update(|r| *r += 1);
            Ok(())
        });
    };
    view! {
        <p class="muted sm">"Connect issue trackers and chat tools. When someone highlights text and chooses “Create task”, Codex POSTs "<code>"{title, description, source, requested_by}"</code>" to the webhook and links the result back to the page. Use your tracker's incoming-webhook / automation URL (Jira Automation, Linear, GitHub Actions, Zapier, Slack workflow…)."</p>
        <div class="card row gap wrap">
            <input class="input" placeholder="Name (e.g. Jira – Platform)" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/>
            <select class="input" on:change=move |ev| kind.set(event_target_value(&ev))>
                {["jira", "linear", "github", "asana", "slack", "webhook"].into_iter().map(|k| view! { <option value=k>{k}</option> }).collect_view()}
            </select>
            <input class="input grow" placeholder="https://hooks.example.com/…" prop:value=move || url.get() on:input=move |ev| url.set(event_target_value(&ev))/>
            <button class="btn primary" on:click=add>"Connect"</button>
        </div>
        <div class="list">
            {move || list.get().into_iter().map(|i| {
                let id = i.id.clone();
                view! {
                    <div class="list-row">
                        <span class="chip">{i.kind.clone()}</span>
                        <b>{i.name.clone()}</b>
                        <code class="grow truncate muted xs">{i.url.clone()}</code>
                        <button class="icon-btn danger" on:click=move |_| {
                            let id = id.clone();
                            spawn(async move { let _: Value = api::del(&format!("/api/integrations/{id}")).await?; rev.update(|r| *r += 1); Ok(()) });
                        }><Icon name="trash" size=14/></button>
                    </div>
                }
            }).collect_view()}
        </div>
    }
}

#[component]
fn Rings() -> impl IntoView {
    let list = RwSignal::new(None::<Vec<AdminUserRow>>);
    load_users(list);
    let rings = [
        ("canary", "Canary", "Gets new capabilities first. Use for a small internal group that tolerates rough edges."),
        ("preview", "Preview", "Early access after canary validation — e.g. the research agent and experimental AI features."),
        ("stable", "Stable", "Default ring. Only generally available features."),
    ];
    view! {
        <p class="muted sm">"Release rings let you roll features out progressively. Move people between rings from the People tab or here."</p>
        <div class="rings">
            {rings.into_iter().map(|(k, l, d)| view! {
                <div class="card ring">
                    <div class="row gap"><h3 class="grow">{l}</h3><span class="chip">{move || list.get().unwrap_or_default().iter().filter(|u| u.user.ring == k).count()}" people"</span></div>
                    <p class="muted sm">{d}</p>
                    <div class="ring-people">
                        {move || list.get().unwrap_or_default().into_iter().filter(|u| u.user.ring == k).map(|u| {
                            let id = u.user.id.clone();
                            view! {
                                <div class="row gap">
                                    <Avatar name=u.user.name.clone() color=u.user.color.clone() size=22/>
                                    <span class="grow">{u.user.name.clone()}</span>
                                    <select class="input xs" on:change=move |ev| update_user(id.clone(), json!({ "ring": event_target_value(&ev) }), list)>
                                        {["stable", "preview", "canary"].into_iter().map(|r| view! { <option value=r selected=r == k>{r}</option> }).collect_view()}
                                    </select>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                </div>
            }).collect_view()}
        </div>
    }
}

fn fmt_size(bytes: i64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{bytes} B")
    }
}

/// Link that downloads an admin-only file (the session token rides in the query string,
/// as for media, so a plain link works).
fn admin_download_url(path: &str) -> String {
    format!("{}?token={}", api::url(path), api::token().unwrap_or_default())
}

#[component]
fn Backups() -> impl IntoView {
    let status = RwSignal::new(None::<BackupStatus>);
    let busy = RwSignal::new(false);
    let load = move || {
        leptos::task::spawn_local(async move {
            match api::get::<BackupStatus>("/api/admin/backups").await {
                Ok(s) => status.set(Some(s)),
                Err(e) => ctx().err(e),
            }
        });
    };
    load();
    let backup_now = move |_| {
        busy.set(true);
        spawn(async move {
            let r: Result<BackupFile, String> = api::post("/api/admin/backups", &json!({})).await;
            busy.set(false);
            let b = r?;
            ctx().ok(format!("Backup saved: {}", b.name));
            load();
            Ok(())
        });
    };
    view! {
        <div class="callout info"><span>"💾"</span><div>
            "Snapshots are complete copies of the workspace database: pages, history, comments, databases, people and settings. Taking one never interrupts anyone who is editing. "
            "A full backup also includes uploaded files (images, videos, attachments), packed as one zip with restore instructions inside."
        </div></div>
        {move || status.get().map(|s| view! {
            <div class="muted sm">
                {if s.every_hours == 0 {
                    "Scheduled backups are off (CODEX_BACKUP_HOURS=0). ".to_string()
                } else if s.every_hours == 24 {
                    format!("A snapshot is taken automatically once a day; the newest {} are kept. ", s.keep)
                } else {
                    format!("A snapshot is taken automatically every {} hours; the newest {} are kept. ", s.every_hours, s.keep)
                }}
                "Saved in "<code>{s.folder.clone()}</code>
            </div>
        })}
        <div class="row gap">
            <button class="btn primary sm" disabled=move || busy.get() on:click=backup_now>
                <Icon name="archive" size=14/>{move || if busy.get() { "Backing up…" } else { "Back up now" }}
            </button>
            <a class="btn sm" href=move || admin_download_url("/api/admin/backups/full") download="">
                <Icon name="download" size=14/>"Download full backup (database + files)"
            </a>
        </div>
        <table class="data-table">
            <thead><tr><th>"Snapshot"</th><th>"Taken"</th><th>"Size"</th><th></th></tr></thead>
            <tbody>
                {move || match status.get() {
                    None => view! { <tr><td colspan="4"><Skeleton kind="table" rows=3/></td></tr> }.into_any(),
                    Some(s) if s.files.is_empty() => view! { <tr><td colspan="4" class="muted">"No snapshots yet. The first scheduled one is taken a minute after the server starts, or use Back up now."</td></tr> }.into_any(),
                    Some(s) => s.files.into_iter().map(|b| {
                        let href = admin_download_url(&format!("/api/admin/backups/{}", b.name));
                        view! {
                            <tr>
                                <td class="mono xs">{b.name.clone()}</td>
                                <td class="nowrap xs" title=fmt_date(b.created_at)>{ago(b.created_at)}</td>
                                <td class="xs">{fmt_size(b.size)}</td>
                                <td><a class="btn sm ghost" href=href download=b.name.clone()><Icon name="download" size=14/>"Download"</a></td>
                            </tr>
                        }
                    }).collect_view().into_any(),
                }}
            </tbody>
        </table>
        <p class="muted xs">"To restore, stop the server, put a snapshot (renamed to codex.db) in its data folder, and start it again. The full-backup zip has step-by-step instructions."</p>
    }
}

/// Thumbs up / down people gave AI answers, and the latest unhelpful questions.
#[component]
fn AiFeedbackSummary() -> impl IntoView {
    let data = RwSignal::new(None::<serde_json::Value>);
    leptos::task::spawn_local(async move {
        if let Ok(v) = api::get::<serde_json::Value>("/api/admin/ai-feedback").await {
            let _ = data.try_set(Some(v));
        }
    });
    move || {
        data.get().map(|v| {
            let (up, down) = (v["up"].as_i64().unwrap_or(0), v["down"].as_i64().unwrap_or(0));
            let recent = v["recent"].as_array().cloned().unwrap_or_default();
            view! {
                <div class="ai-feedback-summary">
                    <div class="label-sm">"Answer feedback"</div>
                    {if up + down == 0 {
                        view! { <p class="muted sm">"No one has rated an answer yet."</p> }.into_any()
                    } else {
                        view! {
                            <p class="sm">{format!("👍 {up} helpful · 👎 {down} not helpful ({}% helpful)", up * 100 / (up + down))}</p>
                            {(!recent.is_empty()).then(|| view! {
                                <div class="muted xs">"Recent questions marked not helpful"</div>
                                <ul class="feedback-list">
                                    {recent.into_iter().map(|r| view! {
                                        <li><span>{r["question"].as_str().unwrap_or("").to_string()}</span><span class="muted xs">{format!(" — {}, {}", r["by"].as_str().unwrap_or(""), ago(r["at"].as_i64().unwrap_or(0)))}</span></li>
                                    }).collect_view()}
                                </ul>
                            })}
                        }.into_any()
                    }}
                </div>
            }
        })
    }
}

/// The demo pages made on first launch, and a way to remove them.
#[component]
pub fn SampleContent() -> impl IntoView {
    let info = RwSignal::new(None::<(i64, i64)>);
    let ask = RwSignal::new(None::<crate::confirm::Ask>);
    leptos::task::spawn_local(async move {
        if let Ok(v) = api::get::<Value>("/api/admin/sample-content").await {
            let _ = info.try_set(Some((v["pages"].as_i64().unwrap_or(0), v["spaces"].as_i64().unwrap_or(0))));
        }
    });
    let remove = move |_| {
        let (pages, _) = info.get_untracked().unwrap_or_default();
        ask.set(Some(crate::confirm::Ask {
            title: "Remove the sample content?".into(),
            body: format!("Deletes the {pages} example pages Codex created on first launch, and their sample spaces once they're empty. Pages people wrote stay: any inside an example page move to the top of their space. This can't be undone."),
            phrase: "remove".into(),
            action: "Remove sample content".into(),
            run: Callback::new(move |_| {
                spawn(async move {
                    let r: Value = api::del("/api/admin/sample-content").await?;
                    info.set(Some((0, 0)));
                    let c = ctx();
                    c.tree_rev.update(|v| *v += 1);
                    c.refresh_spaces();
                    c.ok(format!("Removed {} sample pages", r["pages"].as_i64().unwrap_or(0)));
                    Ok(())
                });
            }),
        }));
    };
    move || {
        info.get().filter(|(p, _)| *p > 0).map(|(pages, spaces)| view! {
            <div class="card sample-card">
                <h3><Icon name="file"/>" Sample content"</h3>
                <p class="muted sm">{format!("Codex added {pages} example pages in {spaces} spaces to show what it can do. Remove them when you're ready to start fresh.")}</p>
                <button class="btn sm ghost danger" on:click=remove>"Remove sample content…"</button>
                <crate::confirm::ConfirmHost ask=ask/>
            </div>
        })
    }
}
