use crate::{api, icons::Icon, shell::Avatar, state::*};
use codex_core::*;
use leptos::prelude::*;

#[component]
pub fn PageLink(page: PageMeta, #[prop(optional)] meta: Option<String>) -> impl IntoView {
    view! {
        <a class="page-link" href=format!("#/page/{}", page.id)>
            <span class="page-icon">{page_icon(&page)}</span>
            <span class="page-link-title truncate">{page.title.clone()}</span>
            <span class="muted xs">{meta.unwrap_or_else(|| ago(page.updated_at))}</span>
        </a>
    }
}

#[component]
pub fn AnnouncementBanner(a: Announcement) -> impl IntoView {
    view! {
        <div class=format!("announcement sev-{}", a.severity)>
            <div class="announcement-icon">{match a.severity.as_str() { "critical" => "🚨", "notice" => "📣", _ => "ℹ️" }}</div>
            <div class="grow">
                <div class="announcement-title">{a.title.clone()}</div>
                <div class="announcement-body">{a.body.clone()}</div>
                <div class="muted xs">{a.author_name.clone()}" · "{ago(a.created_at)}</div>
            </div>
        </div>
    }
}

fn greeting() -> &'static str {
    let h = js_sys::Date::new_0().get_hours();
    match h {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    }
}

#[component]
pub fn Home() -> impl IntoView {
    let c = ctx();
    let data = RwSignal::new(None::<HomeData>);
    leptos::task::spawn_local(async move {
        match api::get::<HomeData>("/api/home").await {
            Ok(d) => data.set(Some(d)),
            Err(e) => c.err(e),
        }
    });
    let first_space = move || c.spaces.get().into_iter().find(|s| s.my_role == "admin" || s.my_role == "editor").map(|s| s.id);
    let quick = move |kind: &'static str| {
        move |_| {
            if let Some(s) = first_space() {
                c.new_page.set(Some((s, None)));
                let _ = kind;
            } else {
                c.err("You need edit access to a space first");
            }
        }
    };
    view! {
        <div class="page-wrap">
            <div class="hero">
                <div>
                    <h1 class="hero-title">{move || format!("{}, {}", greeting(), c.user.get().map(|u| u.name.split_whitespace().next().unwrap_or("").to_string()).unwrap_or_default())}</h1>
                    <p class="muted">"Here's what's happening across your workspace."</p>
                </div>
                <div class="hero-actions">
                    <button class="btn primary" on:click=quick("page")><Icon name="plus"/>"New"</button>
                    <Show when=move || ctx().ai_enabled()>
                        <button class="btn" on:click=move |_| navigate("/ai")><Icon name="sparkles"/>"Ask AI"</button>
                    </Show>
                </div>
            </div>
            {move || data.get().map(|d| {
                let d2 = d.clone();
                view! {
                    {d.announcements.iter().filter(|a| a.pinned || a.severity == "critical").take(2).cloned().map(|a| view! { <AnnouncementBanner a=a/> }).collect_view()}
                    <div class="dash-grid">
                        <section class="card">
                            <div class="card-head"><h3><Icon name="edit"/>"Your drafts & live docs"</h3></div>
                            {if d.drafts.is_empty() { view! { <div class="empty sm">"Nothing in progress. Start something new!"</div> }.into_any() }
                             else { d.drafts.into_iter().map(|p| view! { <PageLink page=p/> }).collect_view().into_any() }}
                        </section>
                        <section class="card">
                            <div class="card-head"><h3><Icon name="star"/>"Pinned"</h3></div>
                            {if d.starred.is_empty() { view! { <div class="empty sm">"Star pages to pin them here."</div> }.into_any() }
                             else { d.starred.into_iter().map(|p| view! { <PageLink page=p/> }).collect_view().into_any() }}
                        </section>
                        <section class="card">
                            <div class="card-head"><h3><Icon name="eye"/>"Recently viewed"</h3></div>
                            {if d.recent.is_empty() { view! { <div class="empty sm">"Pages you visit show up here."</div> }.into_any() }
                             else { d.recent.into_iter().map(|p| view! { <PageLink page=p/> }).collect_view().into_any() }}
                        </section>
                        <section class="card">
                            <div class="card-head"><h3><Icon name="check"/>"Your follow-ups"</h3></div>
                            {if d2.followups.is_empty() { view! { <div class="empty sm">"No assigned follow-ups. 🎉"</div> }.into_any() }
                             else { d2.followups.iter().cloned().map(|f| {
                                 let id = f.id.clone();
                                 let done = RwSignal::new(f.done);
                                 view! {
                                    <div class="followup">
                                        <input type="checkbox" prop:checked=move || done.get() on:change=move |_| {
                                            let id = id.clone();
                                            done.update(|d| *d = !*d);
                                            let v = done.get_untracked();
                                            spawn(async move { let _: Comment = api::put(&format!("/api/comments/{id}"), &serde_json::json!({"done": v})).await?; Ok(()) });
                                        }/>
                                        <a href=format!("#/page/{}?comment={}", f.page_id, f.id) class="grow">
                                            <div class="truncate" class:strike=move || done.get()>{f.body.clone()}</div>
                                            <div class="muted xs">{f.page_title.clone()}{f.due.clone().map(|d| format!(" · due {d}"))}</div>
                                        </a>
                                    </div>
                                 }
                             }).collect_view().into_any() }}
                        </section>
                        <section class="card span-2">
                            <div class="card-head"><h3><Icon name="activity"/>"Activity"</h3></div>
                            <div class="feed">
                                {d2.feed.iter().cloned().map(|a| view! {
                                    <a class="feed-item" href=format!("#/page/{}", a.page_id)>
                                        <span class="feed-dot"></span>
                                        <span class="grow"><b>{a.who.clone()}</b>" "{a.action.clone()}" "<span class="feed-title">{kind_icon(&a.kind)}" "{a.title.clone()}</span>
                                            <span class="muted">" in "{a.space_name.clone()}</span></span>
                                        <span class="muted xs nowrap">{ago(a.at)}</span>
                                    </a>
                                }).collect_view()}
                            </div>
                        </section>
                    </div>
                }
            })}
            <Show when=move || data.get().is_none()><div class="skeleton-grid"><div class="skeleton"></div><div class="skeleton"></div><div class="skeleton"></div></div></Show>
        </div>
    }
}

#[component]
pub fn Portal() -> impl IntoView {
    let c = ctx();
    let data = RwSignal::new(None::<PortalData>);
    let load = move || {
        leptos::task::spawn_local(async move {
            if let Ok(d) = api::get::<PortalData>("/api/portal").await {
                data.set(Some(d));
            }
        });
    };
    load();
    let composing = RwSignal::new(false);
    let title = RwSignal::new(String::new());
    let body = RwSignal::new(String::new());
    let sev = RwSignal::new("info".to_string());
    let post = move |_| {
        let a = Announcement { title: title.get_untracked(), body: body.get_untracked(), severity: sev.get_untracked(), pinned: true, ..Default::default() };
        spawn(async move {
            let _: Announcement = api::post("/api/announcements", &a).await?;
            composing.set(false);
            title.set(String::new());
            body.set(String::new());
            load();
            Ok(())
        });
    };
    let is_admin = move || c.user.get().map(|u| u.is_admin()).unwrap_or(false);
    view! {
        <div class="page-wrap">
            <div class="hero">
                <div>
                    <h1 class="hero-title">{move || format!("{} portal", c.info.get().name)}</h1>
                    <p class="muted">"Announcements, notices and the directory of every space."</p>
                </div>
                <Show when=is_admin>
                    <button class="btn primary" on:click=move |_| composing.update(|v| *v = !*v)><Icon name="plus"/>"Announcement"</button>
                </Show>
            </div>
            <Show when=move || composing.get()>
                <div class="card compose">
                    <input class="input" placeholder="Headline" prop:value=move || title.get() on:input=move |ev| title.set(event_target_value(&ev))/>
                    <textarea class="input" rows="3" placeholder="What does everyone need to know?" prop:value=move || body.get() on:input=move |ev| body.set(event_target_value(&ev))></textarea>
                    <div class="row gap">
                        <select class="input sm" on:change=move |ev| sev.set(event_target_value(&ev))>
                            <option value="info">"Info"</option>
                            <option value="notice">"Notice"</option>
                            <option value="critical">"Critical (notifies everyone)"</option>
                        </select>
                        <div class="grow"></div>
                        <button class="btn primary" on:click=post>"Publish"</button>
                    </div>
                </div>
            </Show>
            {move || data.get().map(|d| view! {
                <div class="stack">
                    {d.announcements.into_iter().map(|a| {
                        let id = a.id.clone();
                        view! {
                            <div class="announce-row">
                                <AnnouncementBanner a=a/>
                                <Show when=is_admin>
                                    {
                                        let id = id.clone();
                                        view! { <button class="icon-btn ghost" title="Remove" on:click=move |_| {
                                            let id = id.clone();
                                            spawn(async move { let _: serde_json::Value = api::del(&format!("/api/announcements/{id}")).await?; load(); Ok(()) });
                                        }><Icon name="trash"/></button> }
                                    }
                                </Show>
                            </div>
                        }
                    }).collect_view()}
                </div>
                <h2 class="section-title">"Spaces"</h2>
                <div class="space-grid">
                    {d.spaces.into_iter().map(|s| view! {
                        <a class="space-card" href=format!("#/space/{}", s.id)>
                            <div class="space-card-icon">{s.icon.clone()}</div>
                            <div class="space-card-name">{s.name.clone()}</div>
                            <div class="muted sm clamp-2">{s.description.clone()}</div>
                            <div class="space-card-meta"><span class="chip">{s.key.clone()}</span><span class="muted xs">{s.page_count}" pages · "{s.region.to_uppercase()}</span></div>
                        </a>
                    }).collect_view()}
                </div>
                <div class="two-col">
                    <section class="card">
                        <div class="card-head"><h3>"🔥 Popular this month"</h3></div>
                        {d.popular.into_iter().map(|(p, n)| view! { <PageLink page=p meta=format!("{n} views")/> }).collect_view()}
                    </section>
                    <section class="card">
                        <div class="card-head"><h3>"🆕 Recently created"</h3></div>
                        {d.new_pages.into_iter().map(|p| { let by = ctx().user_name(&p.created_by); view! { <PageLink page=p meta=by/> } }).collect_view()}
                    </section>
                </div>
            })}
        </div>
    }
}

#[component]
pub fn PresenceStack(peers: Signal<Vec<Peer>>) -> impl IntoView {
    view! {
        <div class="presence-stack">
            {move || {
                let mut seen = vec![];
                peers.get().into_iter().filter(|p| { if seen.contains(&p.user_id) { false } else { seen.push(p.user_id.clone()); true } }).take(6)
                    .map(|p| view! { <Avatar name=p.name.clone() color=p.color.clone() size=26/> }).collect_view()
            }}
        </div>
    }
}
