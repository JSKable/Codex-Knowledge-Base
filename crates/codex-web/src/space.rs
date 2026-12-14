use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;

#[component]
pub fn SpaceView(id: String) -> impl IntoView {
    let c = ctx();
    let sort = RwSignal::new("tree".to_string());
    let space = RwSignal::new(None::<Space>);
    let pages = RwSignal::new(Vec::<PageMeta>::new());
    let archived = RwSignal::new(Vec::<PageMeta>::new());
    let members = RwSignal::new(Vec::<SpaceMember>::new());
    let tab = RwSignal::new("pages".to_string());
    let importing = RwSignal::new(false);
    let filter = RwSignal::new("all".to_string());
    let sid = StoredValue::new(id.clone());
    let load = move || {
        let id = sid.get_value();
        leptos::task::spawn_local(async move {
            match api::get::<Space>(&format!("/api/spaces/{id}")).await {
                Ok(s) => space.set(Some(s)),
                Err(e) => c.err(e),
            }
            if let Ok(p) = api::get::<Vec<PageMeta>>(&format!("/api/spaces/{id}/tree")).await {
                pages.set(p);
            }
            if let Ok(p) = api::get::<Vec<PageMeta>>(&format!("/api/spaces/{id}/tree?archived=true")).await {
                archived.set(p);
            }
            if let Ok(m) = api::get::<Vec<SpaceMember>>(&format!("/api/spaces/{id}/members")).await {
                members.set(m);
            }
        });
    };
    load();
    let is_admin = move || space.get().map(|s| s.my_role == "admin").unwrap_or(false);
    let can_edit = move || space.get().map(|s| s.my_role == "admin" || s.my_role == "editor").unwrap_or(false);

    view! {
        <div class="page-wrap">
            {move || space.get().map(|s| {
                let sid2 = s.id.clone();
                view! {
                    <div class="space-hero">
                        <div class="space-hero-icon">{s.icon.clone()}</div>
                        <div class="grow">
                            <h1>{s.name.clone()}</h1>
                            <p class="muted">{s.description.clone()}</p>
                            <div class="row gap sm muted">
                                <span class="chip">{s.key.clone()}</span>
                                <span class="chip"><Icon name="globe" size=12/>" "{s.region.to_uppercase()}" residency"</span>
                                <span class="chip" title="Your access to this space">{match s.my_role.as_str() {
                                    "admin" => "You manage this space", "editor" => "You can edit", "commenter" => "You can comment", _ => "You can view",
                                }}</span>
                            </div>
                        </div>
                        <Show when=can_edit>
                            {
                                let sid = sid2.clone();
                                view! {
                                    <div class="row gap">
                                        <button class="btn" title="Import pages from Notion and other tools" on:click=move |_| importing.set(true)><Icon name="upload"/>"Import"</button>
                                        <button class="btn primary" on:click=move |_| c.new_page.set(Some((sid.clone(), None)))><Icon name="plus"/>"Create"</button>
                                    </div>
                                }
                            }
                        </Show>
                    </div>
                }
            })}
            <Show when=move || importing.get()>
                <crate::import::ImportModal
                    space_id=sid.get_value()
                    pages=Signal::derive(move || pages.get())
                    on_close=Callback::new(move |_| { importing.set(false); load(); })/>
            </Show>
            <div class="tabs">
                {[("pages", "Content"), ("members", "People & access"), ("archive", "Archive"), ("settings", "Settings")].into_iter().map(|(k, l)| view! {
                    <button class="tab" class:active=move || tab.get() == k on:click=move |_| tab.set(k.into())>{l}</button>
                }).collect_view()}
            </div>
            {move || match tab.get().as_str() {
                "pages" => view! {
                    <div class="row gap filter-row">
                        {["all", "page", "live", "whiteboard", "database"].into_iter().map(|k| view! {
                            <button class="pill" class:active=move || filter.get() == k on:click=move |_| filter.set(k.into())>
                                {if k == "all" { "All".to_string() } else { format!("{} {}", kind_icon(k), kind_label(k)) }}
                            </button>
                        }).collect_view()}
                    </div>
                    <div class="card list-card content-list">
                        <div class="content-head muted xs">
                            <span class="grow">"Name"</span>
                            <select class="input xs" aria-label="Sort by" prop:value=move || sort.get() on:change=move |ev| sort.set(event_target_value(&ev))>
                                <option value="tree">"Sidebar order"</option>
                                <option value="updated">"Recently updated"</option>
                                <option value="title">"Title A–Z"</option>
                            </select>
                            <span class="col-who">"Last edited by"</span>
                            <span class="col-when">"Updated"</span>
                        </div>
                        {move || {
                            let f = filter.get();
                            let all = pages.get();
                            let list: Vec<PageMeta> = all.iter().filter(|p| f == "all" || p.kind == f).cloned().collect();
                            if list.is_empty() {
                                return view! { <div class="empty">{if f == "all" { "Nothing here yet. Create a page, or import from Notion." } else { "Nothing of this type yet." }}</div> }.into_any();
                            }
                            // Sidebar order shows the nesting; the other sorts are flat lists.
                            let rows: Vec<(PageMeta, usize)> = match sort.get().as_str() {
                                "updated" => { let mut l = list; l.sort_by(|a, b| b.updated_at.cmp(&a.updated_at)); l.into_iter().map(|p| (p, 0)).collect() }
                                "title" => { let mut l = list; l.sort_by_key(|p| p.title.to_lowercase()); l.into_iter().map(|p| (p, 0)).collect() }
                                _ => nested(&list),
                            };
                            rows.into_iter().map(|(p, depth)| {
                                let who = c.user_name(&p.updated_by);
                                view! {
                                    <a class="content-row" href=format!("#/page/{}", p.id) style=format!("padding-left:{}px", 12 + depth * 22)>
                                        <span class="page-icon">{page_icon(&p)}</span>
                                        <span class="grow truncate">{p.title.clone()}<span class="muted xs kind-tag">{kind_label(&p.kind)}</span></span>
                                        <span class="col-who muted xs truncate">{who}</span>
                                        <span class="col-when muted xs" title=fmt_date(p.updated_at)>{ago(p.updated_at)}</span>
                                    </a>
                                }
                            }).collect_view().into_any()
                        }}
                    </div>
                }.into_any(),
                "archive" => view! {
                    <p class="muted">"Archived content is hidden from navigation and search but preserved for reference. Restore it any time."</p>
                    <div class="card list-card">
                        {move || {
                            let list = archived.get();
                            if list.is_empty() { return view! { <div class="empty">"Nothing archived."</div> }.into_any(); }
                            list.into_iter().map(|p| {
                                let id = p.id.clone();
                                view! {
                                    <div class="row between list-row">
                                        <a href=format!("#/page/{}", p.id) class="row gap"><span>{page_icon(&p)}</span><span>{p.title.clone()}</span></a>
                                        <Show when=can_edit>
                                            {
                                                let id = id.clone();
                                                view! { <button class="btn sm" on:click=move |_| {
                                                    let id = id.clone();
                                                    spawn(async move { let _: serde_json::Value = api::post(&format!("/api/pages/{id}/restore"), &()).await?; load(); c.tree_rev.update(|v| *v += 1); c.ok("Restored"); Ok(()) });
                                                }>"Restore"</button> }
                                            }
                                        </Show>
                                    </div>
                                }
                            }).collect_view().into_any()
                        }}
                    </div>
                }.into_any(),
                "members" => view! { <Members sid=sid.get_value() members=members is_admin=Signal::derive(is_admin) reload=Callback::new(move |_| load())/> }.into_any(),
                _ => view! { <SpaceSettings space=space is_admin=Signal::derive(is_admin)/> }.into_any(),
            }}
        </div>
    }
}

#[component]
fn Members(sid: String, members: RwSignal<Vec<SpaceMember>>, is_admin: Signal<bool>, reload: Callback<()>) -> impl IntoView {
    let c = ctx();
    let pick = RwSignal::new(String::new());
    let role = RwSignal::new("editor".to_string());
    let sid = StoredValue::new(sid);
    let set_role = move |uid: String, r: String| {
        let sid = sid.get_value();
        spawn(async move {
            let _: serde_json::Value = api::put(&format!("/api/spaces/{sid}/members"), &serde_json::json!({"user_id": uid, "role": r})).await?;
            reload.run(());
            Ok(())
        });
    };
    view! {
        <div class="card">
            <p class="muted sm">"Members get the role shown here. Everyone else in the organization gets the space's default role (see Settings). Guests only see spaces they're explicitly added to."</p>
            <Show when=move || is_admin.get()>
                <div class="row gap">
                    <select class="input" on:change=move |ev| pick.set(event_target_value(&ev))>
                        <option value="">"Add a person…"</option>
                        {move || c.users.get().into_iter().map(|u| view! { <option value=u.id.clone()>{format!("{} ({}{})", u.name, u.email, if u.role == "guest" { ", guest" } else { "" })}</option> }).collect_view()}
                    </select>
                    <select class="input sm" on:change=move |ev| role.set(event_target_value(&ev)) prop:value=move || role.get()>
                        <option value="admin">"Admin"</option><option value="editor">"Editor"</option><option value="commenter">"Commenter"</option><option value="viewer">"Viewer"</option>
                    </select>
                    <button class="btn primary" on:click=move |_| { let u = pick.get_untracked(); if !u.is_empty() { set_role(u, role.get_untracked()); } }>"Add"</button>
                </div>
            </Show>
            <table class="table">
                <thead><tr><th>"Name"</th><th>"Email"</th><th>"Role"</th></tr></thead>
                <tbody>
                    <For each=move || members.get() key=|m| (m.user_id.clone(), m.role.clone()) let:m>
                        {
                            let uid = m.user_id.clone();
                            view! {
                                <tr>
                                    <td>{m.name.clone()}</td>
                                    <td class="muted">{m.email.clone()}</td>
                                    <td>
                                        <select class="input sm" disabled=move || !is_admin.get() on:change=move |ev| set_role(uid.clone(), event_target_value(&ev))>
                                            {["admin", "editor", "commenter", "viewer", "none"].into_iter().map(|r| view! {
                                                <option value=r selected=m.role == r>{if r == "none" { "Remove".to_string() } else { r.to_string() }}</option>
                                            }).collect_view()}
                                        </select>
                                    </td>
                                </tr>
                            }
                        }
                    </For>
                </tbody>
            </table>
        </div>
    }
}

#[component]
fn SpaceSettings(space: RwSignal<Option<Space>>, is_admin: Signal<bool>) -> impl IntoView {
    let c = ctx();
    let name = RwSignal::new(space.get_untracked().map(|s| s.name).unwrap_or_default());
    let desc = RwSignal::new(space.get_untracked().map(|s| s.description).unwrap_or_default());
    let icon = RwSignal::new(space.get_untracked().map(|s| s.icon).unwrap_or_default());
    let def = RwSignal::new(space.get_untracked().map(|s| s.default_role).unwrap_or_default());
    let region = RwSignal::new(space.get_untracked().map(|s| s.region).unwrap_or_default());
    let save = move |_| {
        let Some(s) = space.get_untracked() else { return };
        let body = serde_json::json!({"name": name.get_untracked(), "description": desc.get_untracked(), "icon": icon.get_untracked(), "default_role": def.get_untracked(), "region": region.get_untracked()});
        spawn(async move {
            let s: Space = api::put(&format!("/api/spaces/{}", s.id), &body).await?;
            space.set(Some(s));
            c.refresh_spaces();
            c.ok("Space updated");
            Ok(())
        });
    };
    let ask = RwSignal::new(None::<crate::confirm::Ask>);
    let archive = move |_| {
        let Some(s) = space.get_untracked() else { return };
        let name = s.name.clone();
        ask.set(Some(crate::confirm::Ask {
            title: format!("Archive the {name} space?"),
            body: format!("{name} and every page in it disappear for everyone, including from search and AI answers."),
            phrase: name,
            action: "Archive space".into(),
            run: Callback::new(move |_| {
                let id = s.id.clone();
                spawn(async move {
                    let _: serde_json::Value = api::del(&format!("/api/spaces/{id}")).await?;
                    c.refresh_spaces();
                    navigate("/");
                    Ok(())
                });
            }),
        }));
    };
    view! {
        <div class="card form narrow">
            <div class="row gap">
                <label class="field" style="width:80px"><span>"Icon"</span><input class="input" prop:value=move || icon.get() on:input=move |ev| icon.set(event_target_value(&ev))/></label>
                <label class="field grow"><span>"Name"</span><input class="input" prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
            </div>
            <label class="field"><span>"Description"</span><textarea class="input" rows="2" prop:value=move || desc.get() on:input=move |ev| desc.set(event_target_value(&ev))></textarea></label>
            <label class="field"><span>"Default access for organization members"</span>
                <select class="input" on:change=move |ev| def.set(event_target_value(&ev))>
                    {["editor", "commenter", "viewer", "none"].into_iter().map(|r| view! { <option value=r selected=move || def.get() == r>{match r { "none" => "No access (members only)", "editor" => "Can edit", "commenter" => "Can comment", _ => "Can view" }}</option> }).collect_view()}
                </select>
            </label>
            <label class="field"><span>"Data residency region"</span>
                <select class="input" on:change=move |ev| region.set(event_target_value(&ev))>
                    {["us", "eu", "apac"].into_iter().map(|r| view! { <option value=r selected=move || region.get() == r>{r.to_uppercase()}</option> }).collect_view()}
                </select>
                <span class="hint">"New uploads for this space are stored in the selected region's partition."</span>
            </label>
            <Show when=move || is_admin.get() fallback=|| view! { <div class="muted">"Only space admins can change settings."</div> }>
                <div class="row between">
                    <button class="btn danger ghost" on:click=archive><Icon name="archive"/>"Archive space"</button>
                    <crate::confirm::ConfirmHost ask=ask/>
                    <button class="btn primary" on:click=save>"Save changes"</button>
                </div>
            </Show>
        </div>
    }
}

/// Pages in sidebar order with their depth, children right after their parent. Pages whose
/// parent isn't in the list (filtered out) start at the top level.
fn nested(list: &[PageMeta]) -> Vec<(PageMeta, usize)> {
    use std::collections::HashMap;
    let ids: std::collections::HashSet<&str> = list.iter().map(|p| p.id.as_str()).collect();
    let mut kids: HashMap<Option<&str>, Vec<&PageMeta>> = HashMap::new();
    for p in list {
        let parent = p.parent_id.as_deref().filter(|x| ids.contains(x));
        kids.entry(parent).or_default().push(p);
    }
    for v in kids.values_mut() {
        v.sort_by(|a, b| a.pos.partial_cmp(&b.pos).unwrap_or(std::cmp::Ordering::Equal));
    }
    let mut out = vec![];
    fn walk<'a>(parent: Option<&'a str>, depth: usize, kids: &HashMap<Option<&'a str>, Vec<&'a PageMeta>>, out: &mut Vec<(PageMeta, usize)>) {
        for p in kids.get(&parent).map(|v| v.as_slice()).unwrap_or(&[]) {
            out.push(((*p).clone(), depth));
            if depth < 12 {
                walk(Some(p.id.as_str()), depth + 1, kids, out);
            }
        }
    }
    walk(None, 0, &kids, &mut out);
    out
}
