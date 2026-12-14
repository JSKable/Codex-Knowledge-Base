use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use std::collections::HashMap;
use wasm_bindgen::JsCast;

#[component]
pub fn Shell() -> impl IntoView {
    let c = ctx();
    crate::swipe::install();
    // On phones the sidebar is an overlay: close it once something in it was chosen.
    Effect::new(move |prev: Option<Route>| {
        let r = c.route.get();
        if prev.is_some_and(|p| p != r) && crate::swipe::is_mobile() {
            c.sidebar_open.set(false);
        }
        r
    });
    // Tell screen readers where they are after moving between pages (the title is set by
    // the page once it has loaded).
    Effect::new(move |prev: Option<Route>| {
        let r = c.route.get();
        if prev.is_some_and(|p| p != r) {
            set_timeout(|| announce(&document().title()), std::time::Duration::from_millis(700));
        }
        r
    });
    // Android's Back button closes the drawer rather than leaving the page.
    Effect::new(move |_| crate::swipe::sync_history(c.sidebar_open.get()));
    // Sidebar width: drag its edge (desktop), remembered per browser.
    let sidebar_w = RwSignal::new(api::store_get("codex.sidebar.w").and_then(|w| w.parse::<i32>().ok()).unwrap_or(264).clamp(200, 440));
    let resizing = RwSignal::new(false);
    let start_resize = move |ev: leptos::ev::PointerEvent| {
        ev.prevent_default();
        resizing.set(true);
        let x0 = ev.client_x();
        let w0 = sidebar_w.get_untracked();
        let mv = window_event_listener(leptos::ev::pointermove, move |e| sidebar_w.set((w0 + e.client_x() - x0).clamp(200, 440)));
        let mv = StoredValue::new(Some(mv));
        let up = StoredValue::new(None::<WindowListenerHandle>);
        up.set_value(Some(window_event_listener(leptos::ev::pointerup, move |_| {
            api::store_set("codex.sidebar.w", &sidebar_w.get_untracked().to_string());
            resizing.set(false);
            if let Some(h) = mv.try_update_value(|h| h.take()).flatten() { h.remove(); }
            if let Some(h) = up.try_update_value(|h| h.take()).flatten() { h.remove(); }
        })));
    };
    view! {
        <div class="app" class:sidebar-collapsed=move || !c.sidebar_open.get() class:resizing=move || resizing.get() style=move || format!("--sidebar-w:{}px", sidebar_w.get())>
            <a class="skip-link" href="#main-content" on:click=move |ev| {
                ev.prevent_default();
                if let Some(m) = document().get_element_by_id("main-content").and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) { let _ = m.focus(); }
            }>"Skip to content"</a>
            <div id="announcer" class="sr-only" role="status" aria-live="polite" aria-atomic="true"></div>
            <Sidebar/>
            <div class="sidebar-resize" role="separator" aria-orientation="vertical" aria-label="Resize sidebar" title="Drag to resize · double-click to reset"
                on:pointerdown=start_resize on:dblclick=move |_| { sidebar_w.set(264); api::store_del("codex.sidebar.w"); }></div>
            <div class="sidebar-scrim" on:click=move |_| c.sidebar_open.set(false)></div>
            <div class="main">
                <Topbar/>
                <PullToRefresh/>
                <main class="content" id="main-content" tabindex="-1">
                    {move || match c.route.get() {
                        Route::Home => view! { <crate::home::Home/> }.into_any(),
                        Route::Portal => view! { <crate::home::Portal/> }.into_any(),
                        Route::Space(id) => view! { <crate::space::SpaceView id=id/> }.into_any(),
                        Route::Page { id, comment, row } => view! { <crate::page::PageView id=id comment=comment row=row/> }.into_any(),
                        Route::Search(q) => view! { <crate::palette::SearchPage q=q/> }.into_any(),
                        Route::Ai(q) => view! { <crate::ai_panel::AiPage q=q/> }.into_any(),
                        Route::Analytics => view! { <crate::analytics::OrgAnalytics/> }.into_any(),
                        Route::Automations => view! { <crate::automations::Automations/> }.into_any(),
                        Route::Admin(tab) => view! { <crate::admin::Admin tab=tab/> }.into_any(),
                        Route::Glossary => view! { <crate::glossary::Glossary/> }.into_any(),
                        Route::Settings => view! { <crate::settings::Settings/> }.into_any(),
                        Route::Inbox => view! { <crate::inbox::Inbox/> }.into_any(),
                        _ => view! { <crate::home::Home/> }.into_any(),
                    }}
                </main>
            </div>
            <BottomTabs/>
            <Show when=move || c.palette.get()>
                <crate::palette::Palette/>
            </Show>
            <Show when=move || c.new_page.get().is_some()>
                <NewPageModal/>
            </Show>
        </div>
    }
}

#[component]
fn NavItem(#[prop(into)] href: String, #[prop(into)] icon: String, #[prop(into)] label: String, active: Signal<bool>) -> impl IntoView {
    view! {
        <a class="nav-item" class:active=move || active.get() href=href>
            <Icon name=icon/>
            <span>{label}</span>
        </a>
    }
}

#[component]
pub fn Sidebar() -> impl IntoView {
    let c = ctx();
    let is = move |f: fn(&Route) -> bool| Signal::derive(move || f(&c.route.get()));
    let is_admin = move || c.user.get().map(|u| u.is_admin()).unwrap_or(false);
    // On phones, choosing anything in the drawer closes it, even the page already open.
    let close_on_pick = move |ev: leptos::ev::MouseEvent| {
        use wasm_bindgen::JsCast;
        let link = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).and_then(|e| e.closest("a[href]").ok().flatten());
        let Some(link) = link else { return };
        if !crate::swipe::is_mobile() {
            return;
        }
        // Navigate through `navigate`, which replaces the drawer's history entry
        // instead of stacking the new page on top of it.
        if let Some(href) = link.get_attribute("href").filter(|h| h.starts_with('#')) {
            ev.prevent_default();
            navigate(&href);
        }
        c.sidebar_open.set(false);
    };
    view! {
        <aside class="sidebar" on:click=close_on_pick>
            <div class="sidebar-head">
                <a href="#/" class="brand">
                    <div class="logo-mark">"C"</div>
                    <div class="brand-text">
                        // The workspace's own name; "Codex" only when it hasn't been named.
                        <div class="brand-name">{move || c.info.get().name}</div>
                        <Show when=move || c.info.get().name != "Codex">
                            <div class="brand-org">"Codex"</div>
                        </Show>
                    </div>
                </a>
                <button class="icon-btn ghost" title="Collapse sidebar" on:click=move |_| c.sidebar_open.set(false)><Icon name="menu"/></button>
            </div>
            <button class="search-trigger" on:click=move |_| c.palette.set(true)>
                <Icon name="search"/><span>"Search or ask…"</span><kbd>"⌘K"</kbd>
            </button>
            <nav class="nav">
                <NavItem href="#/" icon="home" label="Home" active=is(|r| matches!(r, Route::Home))/>
                <NavItem href="#/portal" icon="grid" label="Portal" active=is(|r| matches!(r, Route::Portal))/>
                <NavItem href="#/glossary" icon="book" label="Glossary" active=is(|r| matches!(r, Route::Glossary))/>
                <Show when=is_admin>
                    <NavItem href="#/analytics" icon="chart" label="Analytics" active=is(|r| matches!(r, Route::Analytics))/>
                    <NavItem href="#/automations" icon="zap" label="Automations" active=is(|r| matches!(r, Route::Automations))/>
                    <NavItem href="#/admin" icon="shield" label="Admin" active=is(|r| matches!(r, Route::Admin(_)))/>
                </Show>
            </nav>
            <Show when=move || !c.favorites.get().is_empty()>
                <div class="sidebar-section"><span>"Favorites"</span></div>
                <div class="favorites">
                    <For each=move || c.favorites.get() key=|p| (p.id.clone(), p.title.clone(), p.icon.clone()) children=move |p: PageMeta| {
                        let id = p.id.clone();
                        let active = move || matches!(c.route.get(), Route::Page { id: ref x, .. } if *x == id);
                        view! {
                            <a class="tree-row fav-row" class:active=active href=format!("#/page/{}", p.id) title=p.title.clone()>
                                <span class="fav-icon">{page_icon(&p)}</span>
                                <span class="truncate">{p.title.clone()}</span>
                            </a>
                        }
                    }/>
                </div>
            </Show>
            <div class="sidebar-section">
                <span>"Spaces"</span>
                <Show when=move || c.user.get().map(|u| u.role != "guest").unwrap_or(false)>
                    <button class="icon-btn ghost sm" title="New space" on:click=move |_| new_space()><Icon name="plus" size=14/></button>
                </Show>
            </div>
            <div class="spaces">
                <For each=move || c.spaces.get() key=|s| (s.id.clone(), s.name.clone(), s.icon.clone()) let:s>
                    <SpaceTree space=s/>
                </For>
            </div>
        </aside>
    }
}

fn new_space() {
    let c = ctx();
    let Some(name) = prompt("Name your new space", "") else { return };
    if name.trim().is_empty() {
        return;
    }
    spawn(async move {
        let s: Space = api::post("/api/spaces", &serde_json::json!({ "name": name })).await?;
        c.refresh_spaces();
        navigate(&format!("/space/{}", s.id));
        Ok(())
    });
}

#[component]
fn SpaceTree(space: Space) -> impl IntoView {
    let c = ctx();
    let sid = space.id.clone();
    let open = RwSignal::new(api::store_get(&format!("codex.open.{sid}")).map(|v| v == "1").unwrap_or(true));
    let pages = RwSignal::new(Vec::<PageMeta>::new());
    let sid2 = sid.clone();
    Effect::new(move |_| {
        c.tree_rev.track();
        let sid = sid2.clone();
        leptos::task::spawn_local(async move {
            if let Ok(p) = api::get::<Vec<PageMeta>>(&format!("/api/spaces/{sid}/tree")).await {
                pages.set(p);
            }
        });
    });
    let sid3 = sid.clone();
    let toggle = move |_| {
        open.update(|o| *o = !*o);
        api::store_set(&format!("codex.open.{sid3}"), if open.get_untracked() { "1" } else { "0" });
    };
    let can_create = space.my_role == "admin" || space.my_role == "editor";
    let sid4 = sid.clone();
    let sid5 = sid.clone();
    let active = move || matches!(c.route.get(), Route::Space(ref x) if *x == sid5);
    view! {
        <div class="space">
            <div class="space-row" class:active=active data-space=can_create.then(|| sid.clone())>
                <button class="twisty" on:click=toggle>
                    <span class="chev" class:open=move || open.get()><Icon name="chev-right" size=12/></span>
                </button>
                <a class="space-link" href=format!("#/space/{}", sid) title=space.name.clone()>
                    <span class="space-icon">{space.icon.clone()}</span>
                    <span class="truncate">{space.name.clone()}</span>
                </a>
                {can_create.then(|| view! {
                    <button class="icon-btn ghost sm row-action" title="New page" on:click=move |_| c.new_page.set(Some((sid4.clone(), None)))>
                        <Icon name="plus" size=14/>
                    </button>
                })}
            </div>
            <Show when=move || open.get()>
                <div class="tree">
                    {move || {
                        let index = std::sync::Arc::new(TreeIndex::new(pages.get()));
                        tree_nodes(index, None, 0, can_create)
                    }}
                </div>
            </Show>
        </div>
    }
}

/// A space's pages grouped by parent, in sidebar order. Built once per fetch and
/// shared by every row: workspaces can hold tens of thousands of pages, so rows
/// must never copy or scan the whole list.
#[derive(Default)]
struct TreeIndex {
    kids: HashMap<Option<String>, Vec<PageMeta>>,
}

impl TreeIndex {
    fn new(pages: Vec<PageMeta>) -> Self {
        let mut kids: HashMap<Option<String>, Vec<PageMeta>> = HashMap::new();
        for p in pages {
            kids.entry(p.parent_id.clone()).or_default().push(p);
        }
        TreeIndex { kids }
    }
    fn children(&self, parent: &Option<String>) -> &[PageMeta] {
        self.kids.get(parent).map(|v| v.as_slice()).unwrap_or(&[])
    }
}

/// Rows shown per level before a "Show more" button (a Notion database can bring
/// thousands of child pages).
const TREE_CHUNK: usize = 200;

fn tree_nodes(index: std::sync::Arc<TreeIndex>, parent: Option<String>, depth: usize, can_create: bool) -> AnyView {
    let total = index.children(&parent).len();
    if total == 0 {
        return ().into_any();
    }
    let shown = RwSignal::new(TREE_CHUNK.min(total));
    view! {
        {move || {
            let kids = index.children(&parent);
            let n = shown.get().min(kids.len());
            kids[..n]
                .iter()
                .map(|p| view! { <TreeNode page=p.clone() index=index.clone() depth=depth can_create=can_create/> })
                .collect_view()
        }}
        <Show when=move || { shown.get() < total }>
            <button class="tree-more" style=format!("padding-left:{}px", 30 + depth * 14)
                on:click=move |_| shown.update(|s| *s = (*s + TREE_CHUNK).min(total))>
                {move || format!("Show {} more", total - shown.get())}
            </button>
        </Show>
    }
    .into_any()
}

#[component]
fn TreeNode(page: PageMeta, index: std::sync::Arc<TreeIndex>, depth: usize, can_create: bool) -> impl IntoView {
    let c = ctx();
    let id = page.id.clone();
    let has_kids = !index.children(&Some(id.clone())).is_empty();
    let key = format!("codex.open.{id}");
    let open = RwSignal::new(api::store_get(&key).map(|v| v == "1").unwrap_or(depth == 0));
    let id2 = id.clone();
    let active = move || matches!(c.route.get(), Route::Page { id: ref x, .. } if *x == id2);
    let id_drag = id.clone();
    let id_drop = id.clone();
    let space_drop = page.space_id.clone();
    let drag_label = format!("{} {}", page_icon(&page), page.title);
    let space_id = page.space_id.clone();
    let id_new = id.clone();
    let index2 = index.clone();
    let id_kids = id.clone();
    view! {
        <div class="tree-node">
            <div class="tree-row" class:active=active
                style=format!("padding-left:{}px", 8 + depth * 14)
                data-page=can_create.then(|| id_drag.clone())
                data-space=can_create.then(|| space_drop.clone())
                data-open=move || (open.get() && has_kids).then_some("")
                on:pointerdown=move |ev| {
                    if can_create {
                        crate::tree_dnd::begin(&ev, &id_drop, &drag_label);
                    }
                }
            >
                <button class="twisty" on:click=move |_| { open.update(|o| *o = !*o); api::store_set(&key, if open.get_untracked() { "1" } else { "0" }); }>
                    {has_kids.then(|| view! { <span class="chev" class:open=move || open.get()><Icon name="chev-right" size=12/></span> })}
                </button>
                <a class="tree-link" draggable="false" href=format!("#/page/{}", id) title=page.title.clone()>
                    <span class="page-icon">{page_icon(&page)}</span>
                    <span class="truncate">{page.title.clone()}</span>
                    {page.restricted.then(|| view! { <span class="lock" title="Restricted"><Icon name="lock" size=11/></span> })}
                </a>
                {can_create.then(|| view! {
                    <button class="icon-btn ghost sm row-action" title="Add child page" on:click=move |_| c.new_page.set(Some((space_id.clone(), Some(id_new.clone()))))>
                        <Icon name="plus" size=13/>
                    </button>
                })}
            </div>
            <Show when=move || open.get() && has_kids>
                {tree_nodes(index2.clone(), Some(id_kids.clone()), depth + 1, can_create)}
            </Show>
        </div>
    }
}

#[component]
pub fn Topbar() -> impl IntoView {
    let c = ctx();
    let notif_open = RwSignal::new(false);
    let menu_open = RwSignal::new(false);
    let notifs = RwSignal::new(Vec::<Notification>::new());
    let load_notifs = move || {
        leptos::task::spawn_local(async move {
            if let Ok(n) = api::get::<Vec<Notification>>("/api/notifications").await {
                c.unread.set(n.iter().filter(|n| !n.read).count());
                notifs.set(n);
            }
        });
    };
    load_notifs();
    let open_notifs = move |_| {
        notif_open.update(|o| *o = !*o);
        menu_open.set(false);
        if notif_open.get_untracked() {
            load_notifs();
        }
    };
    let mark_all = move |_| {
        notifs.update(|l| l.iter_mut().for_each(|n| n.read = true));
        c.unread.set(0);
        leptos::task::spawn_local(async move {
            let _: Result<serde_json::Value, _> = api::post("/api/notifications/read", &serde_json::json!({})).await;
        });
    };
    let mark_one = move |id: String| {
        notifs.update(|l| l.iter_mut().filter(|n| n.id == id).for_each(|n| n.read = true));
        c.unread.update(|u| *u = u.saturating_sub(1));
        leptos::task::spawn_local(async move {
            let _: Result<serde_json::Value, _> = api::post("/api/notifications/read", &serde_json::json!({ "id": id })).await;
        });
    };
    let logout = move |_| {
        leptos::task::spawn_local(async move {
            let _: Result<serde_json::Value, _> = api::post("/api/auth/logout", &()).await;
            api::set_token(None);
            c.user.set(None);
            navigate("/");
        });
    };
    view! {
        <header class="topbar">
            <div class="topbar-left">
                <button class="icon-btn ghost mobile-only" on:click=move |_| c.sidebar_open.update(|o| *o = !*o)><Icon name="menu"/></button>
                // Lives in the topbar, not the `.app` grid: as a grid child it took the
                // content column and pushed `.main` into the 0px sidebar column.
                <Show when=move || !c.sidebar_open.get()>
                    <button class="icon-btn ghost sidebar-reopen" title="Expand sidebar" on:click=move |_| c.sidebar_open.set(true)><Icon name="menu"/></button>
                </Show>
            </div>
            <div class="topbar-right">
                <Show when=move || c.ai_enabled()>
                    <button class="btn ghost sm ai-btn" on:click=move |_| navigate("/ai")><Icon name="sparkles"/><span>"Ask AI"</span></button>
                </Show>
                <button class="icon-btn ghost" data-tip=move || if c.theme.get() == "dark" { "Light theme" } else { "Dark theme" } aria-label="Toggle light and dark theme" on:click=move |_| c.theme.update(|t| *t = if t == "dark" { "light".into() } else { "dark".into() })>
                    {move || if c.theme.get() == "dark" { view! { <Icon name="sun"/> }.into_any() } else { view! { <Icon name="moon"/> }.into_any() }}
                </button>
                <div class="pop-anchor">
                    <button class="icon-btn ghost" data-tip=move || (!notif_open.get()).then_some("Notifications") aria-label=move || match c.unread.get() { 0 => "Notifications".to_string(), n => format!("Notifications, {n} unread") } on:click=open_notifs>
                        <Icon name="bell"/>
                        <Show when=move || { c.unread.get() > 0 }>
                            <span class="badge">{move || c.unread.get()}</span>
                        </Show>
                    </button>
                    <Show when=move || notif_open.get()>
                        <div class="backdrop-clear" on:click=move |_| notif_open.set(false)></div>
                        <div class="popover notif-pop">
                            <div class="popover-head row">
                                <span class="grow">"Notifications"</span>
                                <Show when=move || notifs.get().iter().any(|n| !n.read)>
                                    <button class="link-btn xs" on:click=mark_all>"Mark all as read"</button>
                                </Show>
                                <a class="link-btn xs" href="#/inbox" on:click=move |_| notif_open.set(false)>"See all"</a>
                            </div>
                            <div class="notif-list">
                                {move || {
                                    let list = notifs.get();
                                    if list.is_empty() {
                                        return view! { <div class="empty sm">"You're all caught up ✨"</div> }.into_any();
                                    }
                                    list.into_iter().map(|n| {
                                        let link = n.link.clone();
                                        let (id, unread) = (n.id.clone(), !n.read);
                                        view! {
                                            <a class="notif" class:unread=unread href=link on:click=move |_| { notif_open.set(false); if unread { mark_one(id.clone()); } }>
                                                <div class="notif-title">{n.title.clone()}</div>
                                                {(!n.body.is_empty()).then(|| view! { <div class="notif-body">{n.body.chars().take(140).collect::<String>()}</div> })}
                                                <div class="notif-time">{ago(n.created_at)}</div>
                                            </a>
                                        }
                                    }).collect_view().into_any()
                                }}
                            </div>
                        </div>
                    </Show>
                </div>
                <div class="pop-anchor">
                    <button class="avatar-btn" on:click=move |_| { menu_open.update(|o| *o = !*o); notif_open.set(false); }>
                        {move || c.user.get().map(|u| view! { <Avatar name=u.name.clone() color=u.color.clone()/> })}
                    </button>
                    <Show when=move || menu_open.get()>
                        <div class="backdrop-clear" on:click=move |_| menu_open.set(false)></div>
                        <div class="popover menu-pop" on:click=move |_| menu_open.set(false)>
                            {move || c.user.get().map(|u| view! {
                                <div class="menu-user">
                                    <div class="menu-name">{u.name.clone()}</div>
                                    <div class="muted sm">{u.email.clone()}" · "{u.role.clone()}</div>
                                </div>
                            })}
                            <a class="menu-item" href="#/settings"><Icon name="sliders"/>"Settings & API tokens"</a>
                            <a class="menu-item" href="#/glossary"><Icon name="book"/>"Glossary"</a>
                            <button class="menu-item" on:click=logout><Icon name="logout"/>"Sign out"</button>
                        </div>
                    </Show>
                </div>
            </div>
        </header>
    }
}

#[component]
pub fn Avatar(#[prop(into)] name: String, #[prop(into)] color: String, #[prop(optional)] size: Option<u32>) -> impl IntoView {
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
    let s = size.unwrap_or(28);
    view! {
        <span class="avatar" title=name style=format!("background:{color};width:{s}px;height:{s}px;font-size:{}px", s * 2 / 5)>{initials}</span>
    }
}

#[component]
fn NewPageModal() -> impl IntoView {
    let c = ctx();
    let templates = RwSignal::new(Vec::<Template>::new());
    let title = RwSignal::new(String::new());
    let kind = RwSignal::new("page".to_string());
    let tpl = RwSignal::new("blank".to_string());
    leptos::task::spawn_local(async move {
        if let Ok(t) = api::get::<Vec<Template>>("/api/templates").await {
            templates.set(t);
        }
    });
    let create = move || {
        let Some((space, parent)) = c.new_page.get_untracked() else { return };
        let k = kind.get_untracked();
        let t = tpl.get_untracked();
        let template = if t == "blank" || t == "live-blank" || t == "wb-blank" { None } else { Some(t) };
        let req = NewPage { space_id: space, parent_id: parent, title: title.get_untracked(), kind: k, template };
        spawn(async move {
            let p: PageMeta = api::post("/api/pages", &req).await?;
            c.new_page.set(None);
            c.tree_rev.update(|v| *v += 1);
            navigate(&format!("/page/{}", p.id));
            Ok(())
        });
    };
    let kinds = [("page", "Page", "Structured, versioned docs"), ("live", "Live doc", "Real-time co-writing"), ("whiteboard", "Whiteboard", "Infinite visual canvas"), ("database", "Database", "Tables, boards & cards")];
    view! {
        <div class="modal-backdrop" on:click=move |_| c.new_page.set(None)>
            <div class="modal wide" on:click=|ev| ev.stop_propagation()>
                <div class="modal-head">
                    <h2>"Create"</h2>
                    <button class="icon-btn ghost" on:click=move |_| c.new_page.set(None)><Icon name="x"/></button>
                </div>
                <div class="kind-tabs">
                    {kinds.into_iter().map(|(k, label, desc)| view! {
                        <button class="kind-tab" class:active=move || kind.get() == k on:click=move |_| {
                            kind.set(k.to_string());
                            tpl.set(match k { "live" => "live-blank", "whiteboard" => "wb-blank", "database" => "db-tasks", _ => "blank" }.to_string());
                        }>
                            <span class="kind-emoji">{kind_icon(k)}</span>
                            <span class="kind-name">{label}</span>
                            <span class="kind-desc">{desc}</span>
                        </button>
                    }).collect_view()}
                </div>
                <input class="input lg" placeholder="Title" prop:value=move || title.get()
                    on:input=move |ev| title.set(event_target_value(&ev))
                    on:keydown=move |ev| if ev.key() == "Enter" { create() } />
                <div class="label-sm">"Template"</div>
                <div class="template-gallery">
                <div class="template-grid">
                    <For each={move || templates.get().into_iter().filter(|t| t.kind == kind.get()).collect::<Vec<_>>()} key=|t| t.id.clone() children=move |t: Template| {
                            let id = t.id.clone();
                            let id2 = t.id.clone();
                            view! {
                                <button class="template" class:active={ let id = id.clone(); move || tpl.get() == id } aria-pressed=move || (tpl.get() == id).to_string() on:click=move |_| tpl.set(id2.clone())
                                    on:dblclick=move |_| create()>
                                    <span class="template-icon">{t.icon.clone()}</span>
                                    <span class="template-name">{t.name.clone()}</span>
                                    <span class="template-desc">{t.description.clone()}</span>
                                </button>
                            }
                        }/>
                </div>
                <TemplatePreview tpl=tpl kind=kind templates=templates/>
                </div>
                <div class="modal-foot">
                    <button class="btn ghost" on:click=move |_| c.new_page.set(None)>"Cancel"</button>
                    <button class="btn primary" on:click=move |_| create()>"Create"</button>
                </div>
            </div>
        </div>
    }
}

/// What the chosen template starts with: its blocks for pages, a description otherwise.
#[component]
fn TemplatePreview(tpl: RwSignal<String>, kind: RwSignal<String>, templates: RwSignal<Vec<Template>>) -> impl IntoView {
    let blocks = RwSignal::new(None::<Vec<Block>>);
    let cache = StoredValue::new(std::collections::HashMap::<String, Vec<Block>>::new());
    Effect::new(move |_| {
        let id = tpl.get();
        let k = kind.get();
        if k != "page" && k != "live" {
            blocks.set(None);
            return;
        }
        if let Some(b) = cache.with_value(|c| c.get(&id).cloned()) {
            blocks.set(Some(b));
            return;
        }
        leptos::task::spawn_local(async move {
            if let Ok(b) = api::get::<Vec<Block>>(&format!("/api/templates/{id}/preview")).await {
                cache.update_value(|c| {
                    c.insert(id.clone(), b.clone());
                });
                if tpl.get_untracked() == id {
                    let _ = blocks.try_set(Some(b));
                }
            }
        });
    });
    view! {
        <aside class="template-preview" aria-label="Template preview" aria-live="polite">
            {move || {
                let t = templates.get().into_iter().find(|t| t.id == tpl.get());
                let head = t.as_ref().map(|t| view! { <div class="tp-head"><span class="template-icon">{t.icon.clone()}</span><div><b>{t.name.clone()}</b><div class="muted xs">{t.description.clone()}</div></div></div> });
                let body = match blocks.get() {
                    Some(b) if b.is_empty() => view! { <p class="muted sm">"An empty page — start typing, or press / for blocks."</p> }.into_any(),
                    Some(b) => view! { <div class="tp-body"><crate::blocks_view::BlocksView blocks=b/></div> }.into_any(),
                    None => view! { <p class="muted sm tp-other">{match kind.get().as_str() {
                        "whiteboard" => "Opens as a canvas with this layout ready to fill in. You can add more templates from the board's toolbar.",
                        "database" => "Creates a table you can also view as a board, calendar or timeline.",
                        _ => "",
                    }}</p> }.into_any(),
                };
                view! { {head}{body} }
            }}
        </aside>
    }
}

/// Phones: the main places one tap away at the bottom of the screen.
#[component]
fn BottomTabs() -> impl IntoView {
    let c = ctx();
    let tab = move |href: &'static str, icon: &'static str, label: &'static str, on: fn(&Route) -> bool| {
        view! {
            <a class="tab" class:active=move || on(&c.route.get()) aria-current=move || on(&c.route.get()).then_some("page") href=href>
                <Icon name=icon size=21/><span>{label}</span>
            </a>
        }
    };
    view! {
        <nav class="bottom-tabs" aria-label="Main">
            {tab("#/", "home", "Home", |r| matches!(r, Route::Home))}
            {tab("#/search", "search", "Search", |r| matches!(r, Route::Search(_)))}
            {move || c.ai_enabled().then(|| tab("#/ai", "sparkles", "Ask AI", |r| matches!(r, Route::Ai(_))))}
            <a class="tab" class:active=move || matches!(c.route.get(), Route::Inbox) href="#/inbox">
                <span class="tab-icon"><Icon name="bell" size=21/>
                    {move || (c.unread.get() > 0).then(|| view! { <span class="tab-badge" aria-label=format!("{} unread", c.unread.get())>{c.unread.get().min(99)}</span> })}
                </span>
                <span>"Inbox"</span>
            </a>
            <button class="tab" aria-label="Spaces and pages" aria-expanded=move || c.sidebar_open.get().to_string() on:click=move |_| c.sidebar_open.update(|o| *o = !*o)>
                <Icon name="menu" size=21/><span>"Browse"</span>
            </button>
        </nav>
    }
}

/// Touch screens: pull down at the top of a page to reload it.
#[component]
fn PullToRefresh() -> impl IntoView {
    let c = ctx();
    let pull = RwSignal::new(0.0f64);
    let start = StoredValue::new(None::<f64>);
    let content = || document().get_element_by_id("main-content");
    let down = window_event_listener(leptos::ev::touchstart, move |ev| {
        let at_top = content().map(|e| e.scroll_top() <= 0).unwrap_or(false);
        let in_canvas = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).and_then(|e| e.closest(".wb-wrap, .modal, .sidebar, textarea, [contenteditable=true]").ok().flatten()).is_some();
        start.set_value((at_top && !in_canvas && ev.touches().length() == 1).then(|| ev.touches().get(0).map(|t| t.client_y() as f64).unwrap_or(0.0)));
    });
    let mv = window_event_listener(leptos::ev::touchmove, move |ev| {
        let Some(y0) = start.get_value() else { return };
        let y = ev.touches().get(0).map(|t| t.client_y() as f64).unwrap_or(y0);
        pull.set(((y - y0) * 0.5).clamp(0.0, 90.0));
    });
    let up = window_event_listener(leptos::ev::touchend, move |_| {
        if start.get_value().is_some() && pull.get_untracked() >= 70.0 {
            // re-render the current page (it loads afresh), and refresh the sidebar and badges
            c.route.set(c.route.get_untracked());
            c.tree_rev.update(|v| *v += 1);
            c.refresh_spaces();
            announce("Refreshed");
        }
        start.set_value(None);
        pull.set(0.0);
    });
    on_cleanup(move || {
        down.remove();
        mv.remove();
        up.remove();
    });
    view! {
        <div class="ptr" aria-hidden="true" class:ready={move || pull.get() >= 70.0} style=move || format!("height:{}px;opacity:{}", pull.get(), (pull.get() / 70.0).min(1.0))>
            <Icon name="refresh" size=18/><span>{move || if pull.get() >= 70.0 { "Release to refresh" } else { "Pull to refresh" }}</span>
        </div>
    }
}
