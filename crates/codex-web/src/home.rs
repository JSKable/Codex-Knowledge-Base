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
                    <p class="muted">"Your drafts, pinned pages and what changed across the workspace."</p>
                </div>
                <div class="hero-actions">
                    <button class="btn primary" on:click=quick("page")><Icon name="plus"/>"New page"</button>
                </div>
            </div>
            {move || data.get().map(|d| {
                let d2 = d.clone();
                view! {
                    {d.announcements.iter().filter(|a| a.pinned || a.severity == "critical").take(2).cloned().map(|a| view! { <AnnouncementBanner a=a/> }).collect_view()}
                    <GetStarted data=d.clone()/>
                    {is_admin().then(|| view! { <crate::admin::SampleContent/> })}
                    <div class="dash-grid">
                        // Only sections with something in them; an empty dashboard is the
                        // Get started card above.
                        {(!d.drafts.is_empty()).then(|| view! { <section class="card">
                            <div class="card-head"><h3><Icon name="edit"/>"Your drafts & live docs"</h3></div>
                            {d.drafts.clone().into_iter().map(|p| view! { <PageLink page=p/> }).collect_view()}
                        </section> })}
                        {(!d.starred.is_empty()).then(|| view! { <section class="card">
                            <div class="card-head"><h3><Icon name="star"/>"Pinned"</h3></div>
                            {d.starred.clone().into_iter().map(|p| view! { <PageLink page=p/> }).collect_view()}
                        </section> })}
                        {(!d.recent.is_empty()).then(|| view! { <section class="card">
                            <div class="card-head"><h3><Icon name="eye"/>"Recently viewed"</h3></div>
                            {d.recent.clone().into_iter().map(|p| view! { <PageLink page=p/> }).collect_view()}
                        </section> })}
                        {(!d2.followups.is_empty()).then(|| view! { <section class="card">
                            <div class="card-head"><h3><Icon name="check"/>"Your follow-ups"</h3></div>
                            { d2.followups.iter().cloned().map(|f| {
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
                             }).collect_view() }
                        </section> })}
                        <section class="card span-2">
                            <div class="card-head"><h3><Icon name="activity"/>"Activity"</h3></div>
                            <div class="feed">
                                {group_feed(d2.feed.clone()).into_iter().map(|g| view! { <FeedGroup group=g/> }).collect_view()}
                            </div>
                        </section>
                    </div>
                }
            })}
            <Show when=move || data.get().is_none()><Skeleton kind="cards"/></Show>
        </div>
    }
}

/// Consecutive feed entries by the same person doing the same thing within an hour,
/// shown as one line ("Ada created 8 pages") that expands.
fn group_feed(feed: Vec<Activity>) -> Vec<Vec<Activity>> {
    let mut out: Vec<Vec<Activity>> = vec![];
    for a in feed {
        match out.last_mut() {
            Some(g) if g[0].who == a.who && g[0].action == a.action && (g[0].at - a.at).abs() < 3_600_000 => g.push(a),
            _ => out.push(vec![a]),
        }
    }
    out
}

#[component]
fn FeedGroup(group: Vec<Activity>) -> impl IntoView {
    let c = ctx();
    let first = group[0].clone();
    let color = c.users.get_untracked().into_iter().find(|u| u.name == first.who).map(|u| u.color).unwrap_or_else(|| "#7c5cff".into());
    let item = |a: Activity| view! {
        <a class="feed-item sub" href=format!("#/page/{}", a.page_id)>
            <span class="feed-title">{kind_icon(&a.kind)}" "{a.title.clone()}</span>
            <span class="muted">" in "{a.space_name.clone()}</span>
        </a>
    };
    if group.len() == 1 {
        return view! {
            <a class="feed-item" href=format!("#/page/{}", first.page_id)>
                <Avatar name=first.who.clone() color=color size=22/>
                <span class="grow"><b>{first.who.clone()}</b>" "{first.action.clone()}" "<span class="feed-title">{kind_icon(&first.kind)}" "{first.title.clone()}</span>
                    <span class="muted">" in "{first.space_name.clone()}</span></span>
                <span class="muted xs nowrap">{ago(first.at)}</span>
            </a>
        }
        .into_any();
    }
    let open = RwSignal::new(false);
    let n = group.len();
    let noun = if group.iter().all(|a| a.kind == group[0].kind) { kind_label(&group[0].kind).to_lowercase() + "s" } else { "pages".into() };
    view! {
        <div class="feed-group">
            <button class="feed-item" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                <Avatar name=first.who.clone() color=color size=22/>
                <span class="grow"><b>{first.who.clone()}</b>" "{first.action.clone()}" "{format!("{n} {noun}")}
                    <span class="muted">{move || if open.get() { " · hide".to_string() } else { " · show all".to_string() }}</span></span>
                <span class="muted xs nowrap">{ago(first.at)}</span>
            </button>
            <Show when=move || open.get()>
                <div class="feed-sub">{group.clone().into_iter().map(item).collect_view()}</div>
            </Show>
        </div>
    }
    .into_any()
}

/// First-run checklist, shown until each step is done or it is dismissed.
#[component]
fn GetStarted(data: HomeData) -> impl IntoView {
    let c = ctx();
    let dismissed = RwSignal::new(api::store_get("codex.getstarted.hidden").is_some());
    let tried_search = api::store_get("codex.tried.search").is_some();
    let is_admin = c.user.get_untracked().map(|u| u.is_admin()).unwrap_or(false);
    let others = c.users.get_untracked().len() > 1;
    let made_page = !data.drafts.is_empty() || data.feed.iter().any(|a| Some(&a.who) == c.user.get_untracked().map(|u| u.name).as_ref() && a.action == "created");
    let steps: Vec<(bool, &'static str, &'static str, &'static str)> = vec![
        (made_page, "Create a page", "Use New page, or the + next to a space in the sidebar.", "new"),
        (!data.starred.is_empty(), "Star a page", "Starred pages are pinned here and in the sidebar.", "star"),
        (tried_search, "Search with ⌘K", "Find any page, or ask a question about your docs.", "search"),
        (!is_admin || others, "Invite your team", "Add people so you can write together.", "invite"),
    ];
    let done = steps.iter().filter(|s| s.0).count();
    let total = steps.len();
    if done == total {
        return ().into_any();
    }
    let first_space = move || c.spaces.get_untracked().into_iter().find(|s| s.my_role == "admin" || s.my_role == "editor").map(|s| s.id);
    let inviting = RwSignal::new(false);
    view! {
        <Show when=move || !dismissed.get()>
            <section class="card get-started">
                <div class="card-head">
                    <h3>"Get started"</h3>
                    <span class="muted sm">{format!("{done} of {total} done")}</span>
                    <div class="grow"></div>
                    <button class="link-btn xs" on:click=move |_| { api::store_set("codex.getstarted.hidden", "1"); dismissed.set(true); }>"Hide"</button>
                </div>
                <div class="progress"><div style=format!("width:{}%", done * 100 / total)></div></div>
                <div class="steps">
                    {steps.iter().map(|(ok, title, hint, action)| {
                        let action = *action;
                        let go = move |_| match action {
                            "new" => if let Some(s) = first_space() { c.new_page.set(Some((s, None))) },
                            "search" => c.palette.set(true),
                            "invite" => inviting.update(|v| *v = !*v),
                            _ => navigate("/portal"),
                        };
                        view! {
                            <button class="step" class:done=*ok on:click=go>
                                <span class="step-check">{if *ok { "✓" } else { "" }}</span>
                                <span class="grow"><b>{*title}</b><span class="muted sm">{*hint}</span></span>
                            </button>
                        }
                    }).collect_view()}
                </div>
                <Show when=move || inviting.get()>
                    <InviteForm/>
                </Show>
            </section>
        </Show>
    }
    .into_any()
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
                    <p class="muted">"Company-wide announcements, and every space you can join."</p>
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
pub fn PresenceStack(
    peers: Signal<Vec<Peer>>,
    /// Click an avatar to follow that person (their connection id); None = no follow.
    #[prop(optional)]
    on_follow: Option<Callback<String>>,
    #[prop(optional)] following: Option<Signal<Option<String>>>,
) -> impl IntoView {
    const SHOWN: usize = 5;
    view! {
        <div class="presence-stack" role="group" aria-label="People here now">
            {move || {
                let mut seen = vec![];
                let people: Vec<Peer> = peers.get().into_iter().filter(|p| { if seen.contains(&p.user_id) { false } else { seen.push(p.user_id.clone()); true } }).collect();
                let extra = people.len().saturating_sub(SHOWN);
                let names_extra = people.iter().skip(SHOWN).map(|p| p.name.clone()).collect::<Vec<_>>().join(", ");
                let followed = following.and_then(|f| f.get());
                view! {
                    {people.into_iter().take(SHOWN).map(|p| {
                        let cid = p.cid.clone();
                        let is_followed = followed.as_deref() == Some(cid.as_str());
                        let tip = match (on_follow.is_some(), is_followed) {
                            (true, true) => format!("{} · following (click to stop)", p.name),
                            (true, false) => format!("{} · click to follow", p.name),
                            _ => p.name.clone(),
                        };
                        view! {
                            <button class="presence-btn" class:followed=is_followed data-tip=tip.clone() aria-label=tip
                                style=format!("--ring:{}", p.color)
                                on:click=move |_| if let Some(f) = on_follow { f.run(cid.clone()) }>
                                <Avatar name=p.name.clone() color=p.color.clone() size=26/>
                            </button>
                        }
                    }).collect_view()}
                    {(extra > 0).then(|| view! { <span class="presence-more" data-tip=names_extra>{format!("+{extra}")}</span> })}
                }
            }}
        </div>
    }
}

fn is_admin() -> bool {
    ctx().user.get_untracked().map(|u| u.is_admin()).unwrap_or(false)
}

/// Add teammates without leaving Home: each gets a temporary password to pass on.
#[component]
fn InviteForm() -> impl IntoView {
    let email = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let role = RwSignal::new("member".to_string());
    let made = RwSignal::new(Vec::<(String, String)>::new());
    let busy = RwSignal::new(false);
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = input.get() {
            let _ = i.focus();
        }
    });
    let send = move || {
        let e = email.get_untracked().trim().to_string();
        if !e.contains('@') {
            ctx().err("Enter their email address");
            return;
        }
        let n = name.get_untracked().trim().to_string();
        let n = if n.is_empty() { e.split('@').next().unwrap_or("").to_string() } else { n };
        busy.set(true);
        let body = serde_json::json!({ "email": e, "name": n, "role": role.get_untracked() });
        spawn(async move {
            let r: Result<serde_json::Value, String> = api::post("/api/admin/users", &body).await;
            busy.set(false);
            let r = r?;
            made.update(|m| m.push((r["user"]["email"].as_str().unwrap_or("").to_string(), r["temporary_password"].as_str().unwrap_or("").to_string())));
            email.set(String::new());
            name.set(String::new());
            if let Ok(u) = api::get::<Vec<User>>("/api/users").await {
                ctx().users.set(u);
            }
            Ok(())
        });
    };
    view! {
        <div class="invite-form">
            <div class="row gap wrap">
                <input node_ref=input class="input grow" type="email" placeholder="teammate@company.com" aria-label="Email" prop:value=move || email.get()
                    on:input=move |ev| email.set(event_target_value(&ev)) on:keydown=move |ev| if ev.key() == "Enter" { send() }/>
                <input class="input" placeholder="Name (optional)" aria-label="Name" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))
                    on:keydown=move |ev| if ev.key() == "Enter" { send() }/>
                <select class="input" aria-label="Role" on:change=move |ev| role.set(event_target_value(&ev))>
                    <option value="member">"Member"</option>
                    <option value="guest">"Guest"</option>
                    <option value="admin">"Admin"</option>
                </select>
                <button class="btn primary" disabled=move || busy.get() on:click=move |_| send()>"Add"</button>
            </div>
            <For each=move || made.get() key=|m| m.0.clone() children=move |(e, p): (String, String)| {
                let p2 = p.clone();
                let msg = format!("Codex: sign in as {e} with the temporary password {p}, then change it in Settings.");
                view! {
                    <div class="invite-made">
                        <span>"✅ "<b>{e.clone()}</b>" — temporary password "<code>{p}</code></span>
                        <button class="btn xs" on:click=move |_| { copy_text(&p2); ctx().ok("Password copied"); }>"Copy password"</button>
                        <button class="btn xs ghost" on:click=move |_| { copy_text(&msg); ctx().ok("Invitation copied — paste it to them privately"); }>"Copy invitation"</button>
                    </div>
                }
            }/>
            <p class="muted xs">"Share passwords privately. With single sign-on set up, people can also sign in with your company account."</p>
        </div>
    }
}
