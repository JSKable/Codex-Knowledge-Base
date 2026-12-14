//! Sharing & permissions: page restrictions (inherited by the subtree), public read-only
//! links with expiry, and a pointer to space-level roles.

use crate::{api, icons::Icon, shell::Avatar, state::*};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;

#[component]
pub fn ShareDialog(page: PageFull, on_close: Callback<()>) -> impl IntoView {
    let c = ctx();
    let id = StoredValue::new(page.meta.id.clone());
    let tab = RwSignal::new(if current_hash().contains("share=requests") { "requests" } else { "people" });
    let requests = RwSignal::new(Vec::<AccessRequest>::new());
    let restrictions = RwSignal::new(Vec::<Restriction>::new());
    let links = RwSignal::new(Vec::<ShareLink>::new());
    let days = RwSignal::new(7i64);
    let include_children = RwSignal::new(true);
    let add_user = RwSignal::new(String::new());
    let add_edit = RwSignal::new(false);
    let can_admin = page.can_admin || page.can_edit;
    let load = move || {
        let pid = id.get_value();
        leptos::task::spawn_local(async move {
            if let Ok(r) = api::get::<Vec<Restriction>>(&format!("/api/pages/{pid}/restrictions")).await {
                restrictions.set(r);
            }
            if let Ok(l) = api::get::<Vec<ShareLink>>(&format!("/api/pages/{pid}/shares")).await {
                links.set(l);
            }
        });
    };
    load();
    let load_requests = move || {
        let pid = id.get_value();
        leptos::task::spawn_local(async move {
            if let Ok(r) = api::get::<Vec<AccessRequest>>(&format!("/api/pages/{pid}/access-requests")).await {
                requests.set(r);
            }
        });
    };
    if page.can_edit {
        load_requests();
    }
    let decide = move |rid: String, decision: &'static str| {
        let pid = id.get_value();
        spawn(async move {
            let _: serde_json::Value = api::post(&format!("/api/pages/{pid}/access-requests/{rid}"), &json!({ "decision": decision })).await?;
            ctx().ok(match decision { "decline" => "Request declined", "edit" => "Access granted: can edit", _ => "Access granted: can view" });
            load_requests();
            load();
            Ok(())
        });
    };
    let save_restrictions = move |list: Vec<Restriction>| {
        let pid = id.get_value();
        spawn(async move {
            let r: Vec<Restriction> = api::put(&format!("/api/pages/{pid}/restrictions"), &list).await?;
            restrictions.set(r);
            ctx().tree_rev.update(|x| *x += 1);
            Ok(())
        });
    };
    let restrict_to_me = move |_| {
        let me = ctx().me();
        save_restrictions(vec![Restriction { user_id: me.id, name: me.name, can_edit: true }]);
    };
    let add = move |_| {
        let uidv = add_user.get_untracked();
        if uidv.is_empty() {
            return;
        }
        let mut list = restrictions.get_untracked();
        if list.is_empty() {
            let me = ctx().me();
            list.push(Restriction { user_id: me.id, name: me.name, can_edit: true });
        }
        list.retain(|r| r.user_id != uidv);
        list.push(Restriction { user_id: uidv, name: String::new(), can_edit: add_edit.get_untracked() });
        add_user.set(String::new());
        save_restrictions(list);
    };
    let create_link = move |_| {
        let pid = id.get_value();
        let body = json!({ "days": days.get_untracked(), "include_children": include_children.get_untracked() });
        spawn(async move {
            let l: ShareLink = api::post(&format!("/api/pages/{pid}/shares"), &body).await?;
            copy_text(&link_url(&l.token));
            ctx().ok("Public link created and copied");
            load();
            Ok(())
        });
    };
    let revoke = move |token: String| {
        spawn(async move {
            let _: serde_json::Value = api::del(&format!("/api/share/{token}")).await?;
            ctx().ok("Link revoked");
            load();
            Ok(())
        });
    };
    let space = StoredValue::new(page.space.clone());
    let public_ok = move || c.info.get().flags.iter().any(|f| f == "public_links");
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal wide" on:click=|ev| ev.stop_propagation()>
                <div class="panel-head"><h3>{format!("Share “{}”", page.meta.title)}</h3><div class="grow"></div><button class="icon-btn" on:click=move |_| on_close.run(())><Icon name="x"/></button></div>
                <div class="tabs">
                    <button class:active=move || tab.get() == "people" on:click=move |_| tab.set("people")><Icon name="users" size=14/>"People & restrictions"</button>
                    <button class:active=move || tab.get() == "public" on:click=move |_| tab.set("public")><Icon name="globe" size=14/>"Public link"</button>
                    <button class:active=move || tab.get() == "link" on:click=move |_| tab.set("link")><Icon name="link" size=14/>"Copy link"</button>
                    <Show when=move || !requests.get().is_empty()>
                        <button class:active=move || tab.get() == "requests" on:click=move |_| tab.set("requests")>
                            <Icon name="users" size=14/>"Requests"<span class="count-pill">{move || requests.get().len()}</span>
                        </button>
                    </Show>
                </div>
                {move || match tab.get() {
                    "requests" => view! {
                        <div class="share-section">
                            {move || if requests.get().is_empty() {
                                view! { <div class="empty sm">"No pending requests."</div> }.into_any()
                            } else {
                                requests.get().into_iter().map(|r| {
                                    let (a, b, c) = (r.id.clone(), r.id.clone(), r.id.clone());
                                    let color = ctx().users.get_untracked().into_iter().find(|u| u.id == r.user_id).map(|u| u.color).unwrap_or_else(|| "#888".into());
                                    view! {
                                        <div class="person-row request-row">
                                            <Avatar name=r.user_name.clone() color=color size=32/>
                                            <div class="grow">
                                                <div><b>{r.user_name.clone()}</b>" "<span class="muted xs">{r.user_email.clone()}" · "{ago(r.created_at)}</span></div>
                                                {(!r.message.is_empty()).then(|| view! { <div class="muted sm">"“"{r.message.clone()}"”"</div> })}
                                            </div>
                                            <button class="btn sm primary" on:click=move |_| decide(a.clone(), "view")>"Can view"</button>
                                            <button class="btn sm" on:click=move |_| decide(b.clone(), "edit")>"Can edit"</button>
                                            <button class="btn sm ghost" on:click=move |_| decide(c.clone(), "decline")>"Decline"</button>
                                        </div>
                                    }
                                }).collect_view().into_any()
                            }}
                        </div>
                    }.into_any(),
                    "people" => { let space = space.get_value(); view! {
                        <div class="share-section">
                            <div class="access-row">
                                <span class="access-icon">{space.icon.clone()}</span>
                                <div class="grow">
                                    <b>{format!("Everyone in {}", space.name)}</b>
                                    <div class="muted xs">{move || if restrictions.get().is_empty() { format!("Can access via space role (default: {})", space.default_role) } else { "Blocked by page restrictions below".to_string() }}</div>
                                </div>
                                <a class="btn sm ghost" href=format!("#/space/{}", space.id) on:click=move |_| on_close.run(())>"Manage space roles"</a>
                            </div>
                            {move || {
                                let r = restrictions.get();
                                if r.is_empty() {
                                    view! {
                                        <div class="callout info"><span>"🔓"</span><div>"This page is open to everyone who can see its space. Restrictions apply to this page and everything nested under it."</div></div>
                                        {can_admin.then(|| view! { <button class="btn sm" on:click=restrict_to_me><Icon name="lock" size=14/>"Restrict to specific people"</button> })}
                                    }.into_any()
                                } else {
                                    view! {
                                        <div class="callout warning"><span>"🔒"</span><div>"Only the people below can see this page and its children (organization admins can use audited break-glass access)."</div></div>
                                        <div class="people-list">
                                            {r.into_iter().map(|x| {
                                                let u = ctx().users.get_untracked().into_iter().find(|u| u.id == x.user_id);
                                                let (name, color) = u.map(|u| (u.name, u.color)).unwrap_or((x.name.clone(), "#888".into()));
                                                let uid2 = x.user_id.clone();
                                                let uid3 = x.user_id.clone();
                                                view! {
                                                    <div class="person-row">
                                                        <Avatar name=name.clone() color=color size=28/>
                                                        <span class="grow">{name}</span>
                                                        <select class="input sm" disabled=!can_admin on:change=move |ev| {
                                                            let edit = event_target_value(&ev) == "edit";
                                                            let list = restrictions.get_untracked().into_iter().map(|mut r| { if r.user_id == uid2 { r.can_edit = edit; } r }).collect();
                                                            save_restrictions(list);
                                                        }>
                                                            <option value="view" selected=!x.can_edit>"Can view"</option>
                                                            <option value="edit" selected=x.can_edit>"Can edit"</option>
                                                        </select>
                                                        {can_admin.then(|| view! { <button class="icon-btn" on:click=move |_| {
                                                            let list: Vec<Restriction> = restrictions.get_untracked().into_iter().filter(|r| r.user_id != uid3).collect();
                                                            save_restrictions(list);
                                                        }><Icon name="x" size=14/></button> })}
                                                    </div>
                                                }
                                            }).collect_view()}
                                        </div>
                                        {can_admin.then(|| view! {
                                            <div class="row gap">
                                                <select class="input sm grow" prop:value=move || add_user.get() on:change=move |ev| add_user.set(event_target_value(&ev))>
                                                    <option value="">"Add a person…"</option>
                                                    {move || ctx().users.get().into_iter().filter(|u| !restrictions.get().iter().any(|r| r.user_id == u.id)).map(|u| view! { <option value=u.id.clone()>{format!("{} ({})", u.name, u.email)}</option> }).collect_view()}
                                                </select>
                                                <select class="input sm" on:change=move |ev| add_edit.set(event_target_value(&ev) == "edit")>
                                                    <option value="view">"Can view"</option>
                                                    <option value="edit">"Can edit"</option>
                                                </select>
                                                <button class="btn primary sm" on:click=add>"Add"</button>
                                            </div>
                                            <button class="link-btn xs" on:click=move |_| save_restrictions(vec![])>"Remove all restrictions"</button>
                                        })}
                                    }.into_any()
                                }
                            }}
                        </div>
                    }.into_any() }
                    "public" => view! {
                        <div class="share-section">
                            {move || if !public_ok() {
                                view! { <div class="callout warning"><span>"⛔"</span><div>"Public links are disabled by your organization admin."</div></div> }.into_any()
                            } else {
                                view! {
                                    <p class="muted sm">"Anyone with the link can read this page without signing in. Links are read-only, expire automatically and can be revoked at any time. Every view is counted."</p>
                                    <div class="row gap">
                                        <label class="row gap sm">"Expires in"
                                            <select class="input sm" on:change=move |ev| days.set(event_target_value(&ev).parse().unwrap_or(7))>
                                                <option value="1">"1 day"</option>
                                                <option value="7" selected=true>"7 days"</option>
                                                <option value="30">"30 days"</option>
                                                <option value="90">"90 days"</option>
                                            </select>
                                        </label>
                                        <label class="row gap sm"><input type="checkbox" prop:checked=move || include_children.get() on:change=move |_| include_children.update(|x| *x = !*x)/>"Include child pages"</label>
                                        <div class="grow"></div>
                                        <button class="btn primary sm" on:click=create_link><Icon name="globe" size=14/>"Create link"</button>
                                    </div>
                                }.into_any()
                            }}
                            <div class="links-list">
                                {move || links.get().into_iter().map(|l| {
                                    let url = link_url(&l.token);
                                    let url2 = url.clone();
                                    let tok = l.token.clone();
                                    let expired = l.expires_at > 0 && l.expires_at < now_ms();
                                    view! {
                                        <div class="link-row" class:expired=expired>
                                            <Icon name="globe" size=16/>
                                            <div class="grow link-main">
                                                <code class="truncate" title=url.clone()>{url.clone()}</code>
                                                <span class="muted xs">
                                                    {(!l.created_by.is_empty()).then(|| format!("By {} · ", l.created_by))}
                                                    {match l.views { 0 => "No views yet".to_string(), 1 => "1 view".to_string(), n => format!("{n} views") }}
                                                    {format!(" · {}", if expired { "Expired".to_string() } else if l.expires_at > 0 { format!("expires {}", short_day(l.expires_at)) } else { "never expires".into() })}
                                                    {l.include_children.then_some(" · includes child pages")}
                                                </span>
                                            </div>
                                            {(!expired).then(|| { let url3 = url2.clone(); view! {
                                                <button class="btn sm" on:click=move |_| { copy_text(&url2); ctx().ok("Link copied"); }><Icon name="link" size=14/>"Copy"</button>
                                                {can_share_natively().then(|| view! { <button class="btn sm" on:click=move |_| share_natively("", &url3)><Icon name="share" size=14/>"Share…"</button> })}
                                            } })}
                                            <button class="btn sm ghost danger" on:click=move |_| revoke(tok.clone())>{if expired { "Remove" } else { "Revoke" }}</button>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        </div>
                    }.into_any(),
                    _ => {
                        let internal = format!("{}/#/page/{}", origin(), id.get_value());
                        let embed = format!("<iframe src=\"{}/#/embed/{}\" width=\"100%\" height=\"600\" frameborder=\"0\"></iframe>", origin(), id.get_value());
                        let (i2, e2) = (internal.clone(), embed.clone());
                        view! {
                            <div class="share-section">
                                <label class="field">"Link for people with access"
                                    <div class="row gap"><input class="input grow" readonly=true prop:value=internal/><button class="btn sm" on:click={ let i2 = i2.clone(); move |_| { copy_text(&i2); ctx().ok("Copied"); } }>"Copy"</button>
                                        {can_share_natively().then(|| { let i3 = i2.clone(); view! { <button class="btn sm" on:click=move |_| share_natively(&document().title(), &i3)><Icon name="share" size=14/>"Share…"</button> } })}</div>
                                </label>
                                <label class="field">"Embed code (respects permissions)"
                                    <div class="row gap"><input class="input grow" readonly=true prop:value=embed/><button class="btn sm" on:click=move |_| { copy_text(&e2); ctx().ok("Copied"); }>"Copy"</button></div>
                                </label>
                            </div>
                        }.into_any()
                    }
                }}
            </div>
        </div>
    }
}

fn link_url(token: &str) -> String {
    format!("{}/#/s/{}", origin(), token)
}

/// Phones and some desktops have a system share sheet (Messages, Mail, Slack…).
pub fn can_share_natively() -> bool {
    web_sys::window().map(|w| js_sys::Reflect::has(&w.navigator(), &"share".into()).unwrap_or(false)).unwrap_or(false)
}

/// Open the system share sheet for a link; falls back to copying it.
pub fn share_natively(title: &str, url: &str) {
    use wasm_bindgen::JsCast;
    let Some(nav) = web_sys::window().map(|w| w.navigator()) else { return };
    let data = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&data, &"url".into(), &url.into());
    if !title.is_empty() {
        let _ = js_sys::Reflect::set(&data, &"title".into(), &title.into());
    }
    let share = js_sys::Reflect::get(&nav, &"share".into()).ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    match share.and_then(|f| f.call1(&nav, &data).ok()) {
        // dismissing the sheet rejects the promise: nothing to report
        Some(p) => { if let Ok(p) = p.dyn_into::<js_sys::Promise>() { leptos::task::spawn_local(async move { let _ = wasm_bindgen_futures::JsFuture::from(p).await; }); } }
        None => {
            crate::state::copy_text(url);
            crate::state::ctx().ok("Link copied");
        }
    }
}
