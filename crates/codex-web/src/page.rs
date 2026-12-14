//! A single page: header, metadata, editing/publishing lifecycle and side panels. Dispatches
//! to the document editor, whiteboard or database by page kind.

use crate::{
    api,
    blocks_view::{BlocksView, DocCtx, FloatingToc},
    editor::{Ed, Editor},
    home::PresenceStack,
    icons::Icon,
    realtime::Room,
    state::*,
};
use codex_core::*;
use leptos::prelude::*;
use serde_json::json;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Panel {
    None,
    Comments,
    History,
    Analytics,
    Tasks,
}

#[component]
pub fn PageView(
    id: String,
    #[prop(default = None)] comment: Option<String>,
    #[prop(default = None)] row: Option<String>,
    #[prop(optional)] embed: bool,
) -> impl IntoView {
    let page = RwSignal::new(None::<PageFull>);
    let error = RwSignal::new(None::<String>);
    let rev = RwSignal::new(0u32);
    let idv = StoredValue::new(id.clone());
    Effect::new(move |_| {
        rev.track();
        let id = idv.get_value();
        leptos::task::spawn_local(async move {
            match api::get::<PageFull>(&format!("/api/pages/{id}")).await {
                Ok(p) => {
                    error.set(None);
                    page.set(Some(p));
                }
                Err(e) => error.set(Some(e)),
            }
        });
    });
    // record the view once
    {
        let id = id.clone();
        leptos::task::spawn_local(async move {
            let _ = api::post::<_, serde_json::Value>(&format!("/api/pages/{id}/view"), &json!({})).await;
        });
    }
    let comment = StoredValue::new(comment);
    let row = StoredValue::new(row);
    view! {
        {move || {
            if let Some(e) = error.get() {
                if e == "restricted:elevate" {
                    return view! { <BreakGlass id=idv.get_value() on_done=Callback::new(move |_| rev.update(|r| *r += 1))/> }.into_any();
                }
                if e.contains("don't have access") {
                    return view! { <RequestAccess id=idv.get_value()/> }.into_any();
                }
                return view! { <div class="page-wrap"><div class="empty big"><div class="empty-icon">"🔍"</div><h2>"Can't open this page"</h2><p class="muted">{e}</p><a class="btn" href="#/">"Back home"</a></div></div> }.into_any();
            }
            // re-mount the body only when the page identity/kind changes, not on every reload
            let key = page.with(|p| p.as_ref().map(|p| format!("{}:{}", p.meta.id, p.meta.kind)));
            match key {
                None => view! { <div class="page-wrap"><Skeleton kind="page"/></div> }.into_any(),
                Some(_) => {
                    let full = page.get_untracked().unwrap();
                    view! { <PageBody initial=full page=page reload=rev comment=comment.get_value() row=row.get_value() embed=embed/> }.into_any()
                }
            }
        }}
    }
}

/// "You don't have access": ask the people who look after the page.
#[component]
fn RequestAccess(id: String) -> impl IntoView {
    let message = RwSignal::new(String::new());
    let sent = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let idv = StoredValue::new(id);
    let send = move |_| {
        let id = idv.get_value();
        let m = message.get_untracked();
        busy.set(true);
        spawn(async move {
            let r = api::post::<_, serde_json::Value>(&format!("/api/pages/{id}/request-access"), &json!({ "message": m })).await;
            busy.set(false);
            r?;
            sent.set(true);
            Ok(())
        });
    };
    view! {
        <div class="page-wrap narrow">
            <div class="card request-access">
                <div class="empty-icon">"🔒"</div>
                <h2>"You don't have access to this page"</h2>
                <Show when=move || !sent.get() fallback=|| view! {
                    <div class="callout success"><span>"✅"</span><div>"Request sent. You'll get a notification when someone gives you access."</div></div>
                    <a class="btn" href="#/">"Back home"</a>
                }>
                    <p class="muted">"It's restricted to specific people. Ask for access and the page's owner and the space's admins will be notified."</p>
                    <label class="field">"Message (optional)"
                        <textarea class="input" rows="3" placeholder="Why you need it, e.g. “Reviewing the Q3 plan with Grace”"
                            prop:value=move || message.get() on:input=move |ev| message.set(event_target_value(&ev))></textarea>
                    </label>
                    <div class="row gap">
                        <button class="btn primary" disabled=move || busy.get() on:click=send><Icon name="send"/>"Request access"</button>
                        <a class="btn ghost" href="#/">"Back home"</a>
                    </div>
                </Show>
            </div>
        </div>
    }
}

#[component]
fn BreakGlass(id: String, on_done: Callback<()>) -> impl IntoView {
    let reason = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = move |_| {
        let id = id.clone();
        let j = reason.get_untracked();
        busy.set(true);
        spawn(async move {
            let r = api::post::<_, serde_json::Value>(&format!("/api/pages/{id}/elevate"), &json!({ "justification": j })).await;
            busy.set(false);
            r?;
            ctx().toast("warn", "Temporary access granted for 1 hour. The page author has been notified and this is in the audit log.");
            on_done.run(());
            Ok(())
        });
    };
    view! {
        <div class="page-wrap narrow">
            <div class="card breakglass">
                <div class="row gap"><span class="bg-icon"><Icon name="shield" size=22/></span><h2>"Restricted page"</h2></div>
                <p class="muted">"This page is restricted to specific people. As an organization admin you can request emergency (break-glass) access. Access lasts one hour, is recorded in the tamper-evident audit log, and the page author is alerted immediately."</p>
                <label class="field">"Justification"
                    <textarea class="input" rows="3" placeholder="e.g. Incident SEV-1 #4821: need the runbook while the owner is unreachable"
                        prop:value=move || reason.get() on:input=move |ev| reason.set(event_target_value(&ev))></textarea>
                </label>
                <div class="row gap">
                    <button class="btn danger" disabled=move || busy.get() || reason.get().trim().len() < 15 on:click=submit><Icon name="key"/>"Request break-glass access"</button>
                    <a class="btn ghost" href="#/">"Cancel"</a>
                    <span class="muted xs">{move || format!("{} / 15 characters minimum", reason.get().trim().len())}</span>
                </div>
            </div>
        </div>
    }
}

#[component]
fn PageBody(initial: PageFull, page: RwSignal<Option<PageFull>>, reload: RwSignal<u32>, comment: Option<String>, row: Option<String>, embed: bool) -> impl IntoView {
    let c = ctx();
    let id = initial.meta.id.clone();
    let kind = initial.meta.kind.clone();
    let doc = DocCtx::new(&id, None);
    provide_context(doc);
    doc.blocks.set(initial.blocks.clone());
    doc.children.set(initial.children.clone());
    let room = Room::open(id.clone());
    let title = RwSignal::new(initial.meta.title.clone());
    let layout = RwSignal::new(initial.layout.clone());
    let cover_open = RwSignal::new(false);
    let panel = RwSignal::new(if comment.is_some() { Panel::Comments } else { Panel::None });
    let comments_rev = RwSignal::new(0u32);
    let pending_comment = RwSignal::new(None::<(String, String)>);
    let task_quote = RwSignal::new(None::<(String, String)>);
    // a notification about an access request links here with ?share=requests
    // Follow mode: keep the block that person is working on in view.
    let following = RwSignal::new(None::<String>);
    Effect::new(move |prev: Option<Option<String>>| {
        let Some(cid) = following.get() else { return None };
        let others = room.live.others();
        let Some(peer) = others.into_iter().find(|p| p.cid == cid) else {
            following.set(None); // they left
            return None;
        };
        if peer.block.is_some() && prev.flatten() != peer.block {
            if let Some(b) = peer.block.clone() {
                crate::blocks_view::scroll_to_block(&b);
            }
        }
        peer.block
    });
    let share_open = RwSignal::new(current_hash().contains("share=requests") && initial.can_edit);
    let recorder = RwSignal::new(false);
    let editing = RwSignal::new(initial.meta.kind == "live" || (initial.published.is_none() && initial.can_edit));
    let can_edit = initial.can_edit;
    let idv = StoredValue::new(id.clone());

    // Inline comment threads (open ones), for highlighting their text in the page.
    let focus_comment = RwSignal::new(None::<String>);
    let threads = RwSignal::new(Vec::<(String, String, String)>::new());
    Effect::new(move |_| {
        comments_rev.track();
        let id = idv.get_value();
        leptos::task::spawn_local(async move {
            if let Ok(list) = api::get::<Vec<Comment>>(&format!("/api/pages/{id}/comments")).await {
                let open: Vec<(String, String, String)> = list
                    .into_iter()
                    .filter(|c| c.parent_id.is_none() && !c.resolved)
                    .filter_map(|c| Some((c.id, c.block_id?, c.quote)))
                    .collect();
                let _ = threads.try_set(open);
            }
        });
    });
    let open_thread = move |cid: String| {
        focus_comment.set(Some(cid));
        panel.set(Panel::None);
        request_animation_frame(move || panel.set(Panel::Comments));
    };
    // Mark the commented text (read view) or the block (while editing) after each render.
    Effect::new(move |_| {
        let list = threads.get();
        editing.track();
        doc.blocks.track();
        page.track();
        request_animation_frame(move || mark_comment_threads(&list));
    });

    // keep doc state in sync with reloads (e.g. after publish/restore)
    Effect::new(move |prev: Option<()>| {
        let p = page.get();
        if prev.is_some() {
            if let Some(p) = p {
                doc.blocks.set(p.blocks.clone());
                doc.children.set(p.children.clone());
                title.set(p.meta.title.clone());
                layout.set(p.layout.clone());
            }
        }
    });

    room.subscribe(move |m| match m {
        WsMsg::Block { block, .. } => {
            doc.blocks.update(|v| {
                match v.iter_mut().find(|x| x.id == block.id) {
                    Some(x) => *x = block,
                    None => v.push(block),
                }
                v.sort_by(|a, b| a.pos.partial_cmp(&b.pos).unwrap_or(std::cmp::Ordering::Equal));
            });
        }
        WsMsg::BlockDel { id, .. } => doc.blocks.update(|v| v.retain(|b| b.id != id)),
        WsMsg::Title { title: t, .. } => title.set(t),
        WsMsg::CommentsChanged { .. } => comments_rev.update(|r| *r += 1),
        WsMsg::Reload { .. } => reload.update(|r| *r += 1),
        _ => {}
    });

    let ed = Ed {
        doc,
        live: room.live,
        focused: RwSignal::new(None),
        slash: RwSignal::new(None),
        toolbar: RwSignal::new(None),
        collapsed: RwSignal::new(vec![]),
        gens: StoredValue::new(Default::default()),
        focus_req: RwSignal::new(None),
        on_comment: Callback::new(move |(b, q): (String, String)| {
            pending_comment.set(Some((b, q)));
            panel.set(Panel::Comments);
        }),
        on_task: Callback::new(move |x: (String, String)| task_quote.set(Some(x))),
        recorder,
        block_menu: RwSignal::new(None),
        mention: RwSignal::new(None),
        history: StoredValue::new(Default::default()),
    };

    // title editing (debounced, realtime)
    let title_seq = StoredValue::new(0u32);
    let on_title = move |ev: leptos::ev::Event| {
        let v = event_target_value(&ev);
        title.set(v.clone());
        title_seq.update_value(|s| *s += 1);
        let my = title_seq.get_value();
        set_timeout(
            move || {
                if title_seq.try_get_value() == Some(my) {
                    room.live.send(&WsMsg::Title { from: String::new(), title: v.clone() });
                    c.tree_rev.update(|r| *r += 1);
                }
            },
            std::time::Duration::from_millis(400),
        );
    };

    let meta = Memo::new(move |_| page.get().map(|p| p.meta).unwrap_or_default());
    let full = move || page.get().unwrap_or_default();

    let toggle = move |p: Panel| panel.update(|x| *x = if *x == p { Panel::None } else { p });

    let publish = move |_| {
        let id = idv.get_value();
        let Some(msg) = prompt("Publish a new version — what changed? (optional)", "") else { return };
        spawn(async move {
            let m: PageMeta = api::post(&format!("/api/pages/{id}/publish"), &json!({ "message": msg, "notify_watchers": true })).await?;
            ctx().ok(format!("Published version {}", m.version));
            editing.set(false);
            reload.update(|r| *r += 1);
            Ok(())
        });
    };

    let star = move |_: ()| {
        let id = idv.get_value();
        spawn(async move {
            let _: serde_json::Value = api::post(&format!("/api/pages/{id}/star"), &json!({})).await?;
            reload.update(|r| *r += 1);
            ctx().refresh_favorites();
            Ok(())
        });
    };

    let set_icon = move |_| {
        if !can_edit {
            return;
        }
        let id = idv.get_value();
        let Some(icon) = prompt("Page icon (emoji)", &meta.get_untracked().icon) else { return };
        spawn(async move {
            let _: PageMeta = api::put(&format!("/api/pages/{id}"), &json!({ "icon": icon })).await?;
            reload.update(|r| *r += 1);
            ctx().tree_rev.update(|r| *r += 1);
            Ok(())
        });
    };

    let add_label = move |_| {
        let id = idv.get_value();
        let Some(l) = prompt("Add labels (comma separated)", "") else { return };
        let mut labels = meta.get_untracked().labels;
        labels.extend(l.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
        spawn(async move {
            let _: PageMeta = api::put(&format!("/api/pages/{id}"), &json!({ "labels": labels })).await?;
            reload.update(|r| *r += 1);
            Ok(())
        });
    };
    let remove_label = move |l: String| {
        let id = idv.get_value();
        let labels: Vec<String> = meta.get_untracked().labels.into_iter().filter(|x| *x != l).collect();
        spawn(async move {
            let _: PageMeta = api::put(&format!("/api/pages/{id}"), &json!({ "labels": labels })).await?;
            reload.update(|r| *r += 1);
            Ok(())
        });
    };

    let more_open = RwSignal::new(false);
    // width / cover changes save straight away
    let set_layout = move |field: &'static str, value: String| {
        layout.update(|l| if field == "width" { l.width = value.clone() } else { l.cover = value.clone() });
        let id = idv.get_value();
        spawn(async move {
            let _: PageMeta = api::put(&format!("/api/pages/{id}"), &json!({ field: value })).await?;
            Ok(())
        });
    };
    let upload_cover = move || {
        use wasm_bindgen::JsCast;
        let input: web_sys::HtmlInputElement = document().create_element("input").unwrap().unchecked_into();
        input.set_type("file");
        input.set_accept("image/*");
        let inp = input.clone();
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            let Some(f) = inp.files().and_then(|l| l.get(0)) else { return };
            spawn(async move {
                let m = api::upload(&f, &f.name(), &f.type_(), None).await?;
                set_layout("cover", m.id);
                Ok(())
            });
        });
        input.set_onchange(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
        input.click();
    };
    let kind_s = StoredValue::new(kind.clone());

    let body = match kind.as_str() {
        "whiteboard" => view! { <crate::whiteboard::Whiteboard page=initial.clone() room=room/> }.into_any(),
        "database" => view! { <crate::database::DatabaseView page=initial.clone() room=room open_row=row/> }.into_any(),
        _ => {
            let has_published = initial.published.is_some();
            view! {
                <div class="doc-layout">
                    <div class="doc-main">
                        {move || {
                            if editing.get() && can_edit {
                                view! { <Editor ed=ed can_edit=true/> }.into_any()
                            } else {
                                let blocks = page.with(|p| p.as_ref().map(|p| p.published.clone().unwrap_or_else(|| p.blocks.clone()))).unwrap_or_default();
                                if blocks.is_empty() {
                                    view! { <div class="empty sm">"This page is empty."</div> }.into_any()
                                } else {
                                    view! { <BlocksView blocks=blocks/> }.into_any()
                                }
                            }
                        }}
                    </div>
                    {(!embed).then(|| view! { <FloatingToc blocks=Signal::derive(move || doc.blocks.get())/> })}
                </div>
                {move || (!editing.get() && can_edit && has_published && kind_s.get_value() == "page" && page.with(|p| p.as_ref().map(|p| p.meta.updated_at > p.meta.published_at + 2000).unwrap_or(false)))
                    .then(|| view! { <div class="banner info">"This page has unpublished changes."</div> })}
            }
            .into_any()
        }
    };

    let is_doc = matches!(kind.as_str(), "page" | "live");

    // A "Copy link to block" link (…?block=ID): scroll to that block and flash it.
    if let Some(bid) = current_hash().split_once('?').and_then(|(_, q)| q.split('&').find_map(|kv| kv.strip_prefix("block=")).map(String::from)) {
        set_timeout(
            move || {
                if let Some(el) = document().get_element_by_id(&format!("b-{bid}")) {
                    crate::blocks_view::scroll_to_block(&bid);
                    let _ = el.class_list().add_1("flash");
                }
            },
            std::time::Duration::from_millis(400),
        );
    }

    // Number of blocks that differ from the published version (added, changed or removed).
    let unpublished_changes = move || {
        page.with(|p| {
            let Some(p) = p.as_ref() else { return 0 };
            let Some(published) = p.published.as_ref() else { return 0 };
            doc.blocks.with(|draft| {
                let changed = draft
                    .iter()
                    .filter(|b| !published.iter().any(|x| x.id == b.id && x.text == b.text && x.kind == b.kind && x.props == b.props))
                    .count();
                let removed = published.iter().filter(|x| !draft.iter().any(|b| b.id == x.id)).count();
                changed + removed
            })
        })
    };

    // Single-key shortcuts while reading (never while typing): E edit, C comments,
    // H history, A analytics, S star, Shift+S share, Esc stop editing / close panel.
    // Whiteboards have their own single-key tool shortcuts (S sticky, R rectangle…).
    if !embed && kind != "whiteboard" {
        let handle = window_event_listener(leptos::ev::keydown, move |ev| {
            if ev.meta_key() || ev.ctrl_key() || ev.alt_key() || typing_in_field(&ev) || ev.default_prevented() {
                return;
            }
            let k = ev.key();
            let handled = match k.as_str() {
                "e" | "E" if !ev.shift_key() && can_edit && kind_s.get_value() == "page" && !editing.get_untracked() => {
                    editing.set(true);
                    true
                }
                "c" | "C" => { toggle(Panel::Comments); true }
                "h" | "H" if is_doc => { toggle(Panel::History); true }
                "a" | "A" => { toggle(Panel::Analytics); true }
                "s" if !ev.shift_key() => { star(()); true }
                "S" => { share_open.set(true); true }
                "Escape" => {
                    if panel.get_untracked() != Panel::None {
                        panel.set(Panel::None);
                    } else if editing.get_untracked() && kind_s.get_value() == "page" {
                        editing.set(false);
                        reload.update(|r| *r += 1);
                    }
                    true
                }
                _ => false,
            };
            if handled {
                ev.prevent_default();
            }
        });
        on_cleanup(move || handle.remove());
    }

    view! {
        <div class=format!("page-shell kind-{kind}") class:embed=embed class:with-panel=move || panel.get() != Panel::None>
            <div class="page-main" on:click=move |ev: leptos::ev::MouseEvent| {
                use wasm_bindgen::JsCast;
                let Some(t) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
                // highlighted text, or the comment bubble beside a block being edited
                if let Some(cid) = t.closest("[data-thread]").ok().flatten().and_then(|e| e.get_attribute("data-thread")) {
                    ev.prevent_default();
                    open_thread(cid);
                }
            }>
                {(!embed).then(|| view! {
                    <div class="page-topbar">
                        <nav class="crumbs" aria-label="Breadcrumb">
                            {move || {
                                let f = full();
                                // Space › ancestors › this page; deep paths keep the first and the
                                // last two ancestors, with the rest behind "…".
                                let n = f.crumbs.len();
                                let (head, hidden, tail): (Vec<Crumb>, Vec<Crumb>, Vec<Crumb>) = if n > 3 {
                                    (f.crumbs[..1].to_vec(), f.crumbs[1..n - 2].to_vec(), f.crumbs[n - 2..].to_vec())
                                } else {
                                    (f.crumbs.clone(), vec![], vec![])
                                };
                                let link = |cr: Crumb| view! { <Icon name="chev-right" size=12/><a href=format!("#/page/{}", cr.id) title=cr.title.clone()>{cr.title.clone()}</a> };
                                let hidden_titles = hidden.iter().map(|c| c.title.clone()).collect::<Vec<_>>().join(" › ");
                                let first_hidden = hidden.first().map(|c| c.id.clone());
                                view! {
                                    <a href=format!("#/space/{}", f.space.id)>{f.space.icon.clone()}" "{f.space.name.clone()}</a>
                                    {head.into_iter().map(link).collect_view()}
                                    {first_hidden.map(|id| view! { <Icon name="chev-right" size=12/><a href=format!("#/page/{id}") title=hidden_titles>"…"</a> })}
                                    {tail.into_iter().map(link).collect_view()}
                                    <Icon name="chev-right" size=12/>
                                    <span class="crumb-current" aria-current="page">{move || title.get()}</span>
                                }
                            }}
                        </nav>
                        <div class="grow"></div>
                        <Show when=move || !room.live.connected.get()>
                            <span class="conn-warn" role="status"><span class="conn-dot"></span>"Reconnecting… edits will sync when you're back online"</span>
                        </Show>
                        <Show when=move || following.get().is_some()>
                            <button class="chip follow-chip" on:click=move |_| following.set(None)>
                                {move || format!("Following {} · Stop", room.live.others().into_iter().find(|p| Some(&p.cid) == following.get().as_ref()).map(|p| p.name).unwrap_or_default())}
                            </button>
                        </Show>
                        <PresenceStack peers=Signal::derive(move || room.live.others())
                            following=Signal::derive(move || following.get())
                            on_follow=Callback::new(move |cid: String| following.update(|f| *f = if f.as_ref() == Some(&cid) { None } else { Some(cid) }))/>
                        {move || {
                            let f = full();
                            let k = f.meta.kind.clone();
                            (k == "page" && f.can_edit).then(|| if editing.get() {
                                view! {
                                    <span class="save-state" title="Every edit is saved as you type. Publishing makes it the version readers see.">
                                        {move || if room.live.connected.get() { "Draft saved" } else { "Saving when online…" }}
                                    </span>
                                    <button class="btn ghost sm" data-tip="Stop editing (Esc)" on:click=move |_| { editing.set(false); reload.update(|r| *r += 1); }>"Stop editing"</button>
                                    <button class="btn primary sm" data-tip="Publish this draft for readers" on:click=publish><Icon name="send"/>
                                        {move || match unpublished_changes() { 0 => "Publish".to_string(), 1 => "Publish 1 change".to_string(), n => format!("Publish {n} changes") }}
                                    </button>
                                }.into_any()
                            } else {
                                view! { <button class="btn primary sm" data-tip="Edit (E)" on:click=move |_| editing.set(true)><Icon name="edit"/>"Edit"</button> }.into_any()
                            })
                        }}
                        <button class="icon-btn" class:active=move || full().starred data-tip=move || if full().starred { "Unstar (S)" } else { "Star (S)" } aria-label="Star" on:click=move |_| star(())><Icon name="star"/></button>
                        <button class="btn sm share-btn" data-tip="Share (⇧S)" aria-label="Share" on:click=move |_| share_open.set(true)><Icon name="share"/><span class="btn-label">"Share"</span></button>
                        <button class="icon-btn" class:active=move || panel.get() == Panel::Comments data-tip="Comments (C)" aria-label="Comments" on:click=move |_| toggle(Panel::Comments)><Icon name="message"/></button>
                        {is_doc.then(|| view! { <button class="icon-btn" class:active=move || panel.get() == Panel::History data-tip="Version history (H)" aria-label="Version history" on:click=move |_| toggle(Panel::History)><Icon name="history"/></button> })}
                        <button class="icon-btn" class:active=move || panel.get() == Panel::Analytics data-tip="Page analytics (A)" aria-label="Page analytics" on:click=move |_| toggle(Panel::Analytics)><Icon name="chart"/></button>
                        <div class="menu-wrap">
                            <button class="icon-btn" data-tip="More actions" aria-label="More actions" on:click=move |_| more_open.update(|o| *o = !*o)><Icon name="more"/></button>
                            <Show when=move || more_open.get()>
                                <MoreMenu page=page reload=reload close=Callback::new(move |_| more_open.set(false)) panel=panel recorder=recorder
                                    width=Signal::derive(move || layout.get().width) set_width=Callback::new(move |w: String| set_layout("width", w))/>
                            </Show>
                        </div>
                    </div>
                })}
                {move || {
                    let cover = layout.get().cover;
                    (!cover.is_empty()).then(|| {
                        let style = match cover.strip_prefix("g:") {
                            Some(g) => format!("background:{}", cover_gradient(g)),
                            None => format!("background-image:url('{}')", crate::blocks_view::media_src(&cover)),
                        };
                        view! {
                            <div class="page-cover" style=style>
                                {can_edit.then(|| view! {
                                    <div class="cover-actions">
                                        <button class="btn sm" on:click=move |_| cover_open.set(true)>"Change cover"</button>
                                        <button class="btn sm" on:click=move |_| set_layout("cover", String::new())>"Remove"</button>
                                    </div>
                                })}
                            </div>
                        }
                    })
                }}
                <Show when=move || cover_open.get()>
                    <div class="backdrop-clear" on:click=move |_| cover_open.set(false)></div>
                    <div class="popover cover-picker">
                        <div class="label-sm">"Colors"</div>
                        <div class="cover-swatches">
                            {COVER_GRADIENTS.iter().map(|(k, g)| {
                                let k = *k;
                                view! { <button class="cover-swatch" style=format!("background:{g}") aria-label=format!("Cover: {k}") on:click=move |_| { cover_open.set(false); set_layout("cover", format!("g:{k}")); }></button> }
                            }).collect_view()}
                        </div>
                        <button class="btn sm block" on:click=move |_| { cover_open.set(false); upload_cover(); }><Icon name="upload" size=14/>"Upload an image"</button>
                    </div>
                </Show>
                <div class=move || format!("page-content width-{}", if layout.get().width.is_empty() { "normal".to_string() } else { layout.get().width })
                    class:wide=!is_doc class:has-cover=move || !layout.get().cover.is_empty()>
                    // boards and databases need the room: a one-line header
                    <div class="page-head" class:compact=!is_doc>
                        {(can_edit && is_doc).then(|| view! {
                            <div class="head-actions">
                                <Show when=move || layout.get().cover.is_empty()>
                                    <button class="link-btn xs" on:click=move |_| cover_open.set(true)><Icon name="image" size=13/>" Add cover"</button>
                                </Show>
                            </div>
                        })}
                        <button class="page-icon" on:click=set_icon title="Change icon">{move || page_icon(&meta.get())}</button>
                        {move || if can_edit && (editing.get() || !is_doc) {
                            view! { <input class="title-input" placeholder="Untitled" prop:value=move || title.get() on:input=on_title/> }.into_any()
                        } else {
                            view! { <h1 class="title">{move || title.get()}</h1> }.into_any()
                        }}
                        <div class="page-meta">
                            {move || { let f = full(); view! {
                                <span class="chip kind">{kind_icon(&f.meta.kind)}" "{kind_label(&f.meta.kind)}</span>
                                {(f.meta.kind == "page").then(|| if f.meta.version > 0 {
                                    view! { <span class="chip ok">{format!("v{} published", f.meta.version)}</span> }.into_any()
                                } else { view! { <span class="chip warn">"Draft"</span> }.into_any() })}
                                {f.meta.restricted.then(|| view! { <span class="chip danger"><Icon name="lock" size=12/>" Restricted"</span> })}
                                {f.elevated.then(|| view! { <span class="chip danger"><Icon name="shield" size=12/>" Break-glass access"</span> })}
                                <span class="muted sm">{format!("By {} · edited {} by {}", f.author_name, ago(f.meta.updated_at), f.editor_name)}</span>
                            } }}
                        </div>
                        <div class="labels-row">
                            {move || meta.get().labels.into_iter().map(|l| {
                                let l2 = l.clone();
                                view! { <span class="label"><a href=format!("#/search?q=&label={}", l)>"#"{l.clone()}</a>
                                    {can_edit.then(|| view! { <button class="x" on:click=move |_| remove_label(l2.clone())>"×"</button> })}</span> }
                            }).collect_view()}
                            {can_edit.then(|| view! { <button class="label add" on:click=add_label><Icon name="tag" size=12/>" Add label"</button> })}
                        </div>
                    </div>
                    {body}
                    {(is_doc && !embed).then(|| view! {
                        <Show when=move || !doc.blocks.with(|b| b.iter().any(|b| b.kind == "macro" && b.props["macro"] == "children"))>
                            <ChildPages/>
                        </Show>
                    })}
                </div>
            </div>
            {move || match panel.get() {
                Panel::None => ().into_any(),
                Panel::Comments => view! {
                    <aside class="side-panel">
                        <crate::comments::CommentsPanel page_id=idv.get_value() can_comment=full().can_comment focus=focus_comment.get_untracked().or(comment.clone()) rev=comments_rev pending=pending_comment room=room on_close=Callback::new(move |_| panel.set(Panel::None))/>
                    </aside>
                }.into_any(),
                Panel::History => view! {
                    <aside class="side-panel wide">
                        <crate::history::HistoryPanel page_id=idv.get_value() can_edit=can_edit on_restore=Callback::new(move |_| { editing.set(false); reload.update(|r| *r += 1); }) on_close=Callback::new(move |_| panel.set(Panel::None))/>
                    </aside>
                }.into_any(),
                Panel::Analytics => view! {
                    <aside class="side-panel">
                        <crate::analytics::PageStatsPanel page_id=idv.get_value() on_close=Callback::new(move |_| panel.set(Panel::None))/>
                    </aside>
                }.into_any(),
                Panel::Tasks => view! {
                    <aside class="side-panel">
                        <TasksPanel page_id=idv.get_value() on_close=Callback::new(move |_| panel.set(Panel::None))/>
                    </aside>
                }.into_any(),
            }}
        </div>
        <Show when=move || share_open.get()>
            <crate::share::ShareDialog page=full() on_close=Callback::new(move |_| { share_open.set(false); reload.update(|r| *r += 1); })/>
        </Show>
        {move || task_quote.get().map(|(_, quote)| view! {
            <TaskModal page_id=idv.get_value() quote=quote on_close=Callback::new(move |_| task_quote.set(None)) on_created=Callback::new(move |_| panel.set(Panel::Tasks))/>
        })}
        <Show when=move || recorder.get()>
            <crate::video::Recorder space=full().space.id on_close=Callback::new(move |_| recorder.set(false)) on_done=Callback::new(move |m: Media| {
                recorder.set(false);
                let after = ed.focused.get_untracked().or_else(|| doc.blocks.with_untracked(|v| v.last().map(|b| b.id.clone())));
                if kind_s.get_value() == "page" { editing.set(true); }
                ed.insert_after(after.as_deref(), "video", "", json!({ "media_id": m.id, "name": m.name }));
                ctx().ok("Video message added");
            })/>
        </Show>
    }
}

#[component]
fn ChildPages() -> impl IntoView {
    let doc = expect_context::<DocCtx>();
    view! {
        {move || {
            let kids = doc.children.get();
            (!kids.is_empty()).then(|| view! {
                <div class="child-pages">
                    <div class="label-sm">"Pages in this section"</div>
                    <div class="child-grid">
                        {kids.into_iter().map(|p| view! {
                            <a class="child-card" href=format!("#/page/{}", p.id)>
                                <span class="child-icon">{page_icon(&p)}</span>
                                <span class="truncate">{p.title.clone()}</span>
                            </a>
                        }).collect_view()}
                    </div>
                </div>
            })
        }}
    }
}

#[component]
fn MoreMenu(page: RwSignal<Option<PageFull>>, reload: RwSignal<u32>, close: Callback<()>, panel: RwSignal<Panel>, recorder: RwSignal<bool>, width: Signal<String>, set_width: Callback<String>) -> impl IntoView {
    let c = ctx();
    let f = page.get_untracked().unwrap_or_default();
    let id = StoredValue::new(f.meta.id.clone());
    let kind = f.meta.kind.clone();
    let can_edit = f.can_edit;
    let convert = move |_| {
        close.run(());
        let id = id.get_value();
        spawn(async move {
            let m: PageMeta = api::post(&format!("/api/pages/{id}/convert"), &json!({})).await?;
            ctx().ok(format!("Converted to {}", kind_label(&m.kind).to_lowercase()));
            ctx().tree_rev.update(|r| *r += 1);
            page.set(None);
            reload.update(|r| *r += 1);
            Ok(())
        });
    };
    let archive = move |_| {
        close.run(());
        let id = id.get_value();
        let space = page.get_untracked().map(|p| p.space.id).unwrap_or_default();
        let title = page.get_untracked().map(|p| p.meta.title).unwrap_or_default();
        spawn(async move {
            let _: serde_json::Value = api::post(&format!("/api/pages/{id}/archive"), &json!({})).await?;
            ctx().tree_rev.update(|r| *r += 1);
            navigate(&format!("/space/{space}"));
            // archiving is reversible: offer it right away (also in the space's Archive tab)
            ctx().toast_action("ok", format!("Archived “{title}”"), "Undo", Callback::new(move |_| {
                let id = id.clone();
                spawn(async move {
                    let _: serde_json::Value = api::post(&format!("/api/pages/{id}/restore"), &json!({})).await?;
                    ctx().tree_rev.update(|r| *r += 1);
                    navigate(&format!("/page/{id}"));
                    Ok(())
                });
            }));
            Ok(())
        });
    };
    let delete = move |_| {
        close.run(());
        if !confirm("Permanently delete this page and its children? This cannot be undone.") {
            return;
        }
        let id = id.get_value();
        let space = page.get_untracked().map(|p| p.space.id).unwrap_or_default();
        spawn(async move {
            let _: serde_json::Value = api::del(&format!("/api/pages/{id}")).await?;
            ctx().ok("Deleted");
            ctx().tree_rev.update(|r| *r += 1);
            navigate(&format!("/space/{space}"));
            Ok(())
        });
    };
    let move_to = move |_| {
        close.run(());
        let spaces = c.spaces.get_untracked();
        let list = spaces.iter().map(|s| format!("{} ({})", s.key, s.name)).collect::<Vec<_>>().join(", ");
        let Some(key) = prompt(&format!("Move to which space? Enter its key: {list}"), "") else { return };
        let Some(sp) = spaces.into_iter().find(|s| s.key.eq_ignore_ascii_case(key.trim())) else {
            c.err("No space with that key");
            return;
        };
        let id = id.get_value();
        spawn(async move {
            let _: PageMeta = api::put(&format!("/api/pages/{id}"), &json!({ "space_id": sp.id })).await?;
            ctx().ok(format!("Moved to {}", sp.name));
            ctx().tree_rev.update(|r| *r += 1);
            reload.update(|r| *r += 1);
            Ok(())
        });
    };
    let summarize = move |_| {
        close.run(());
        let id = id.get_value();
        spawn(async move {
            ctx().toast("info", "✨ Summarizing…");
            let r: AiResp = api::post("/api/ai", &AiReq { op: "summarize".into(), page_id: Some(id), ..Default::default() }).await?;
            crate::ai_panel::show_result("Summary", r);
            Ok(())
        });
    };
    let embed_link = move |_| {
        close.run(());
        copy_text(&format!("{}/#/embed/{}", origin(), id.get_value()));
        ctx().ok("Embed link copied");
    };
    let export_md = move |_| {
        close.run(());
        let p = page.get_untracked().unwrap_or_default();
        let md = to_markdown(&p);
        download(&format!("{}.md", p.meta.title), &md, "text/markdown");
    };
    let is_doc = matches!(kind.as_str(), "page" | "live");
    // reading stats, from what readers see (the draft while editing)
    let (words, minutes) = {
        let doc = use_context::<DocCtx>();
        let text: String = doc.map(|d| d.blocks.get_untracked()).unwrap_or_default().iter().map(|b| text::strip_html(&b.text) + " ").collect();
        let w = text.split_whitespace().count();
        (w, (w as f64 / 230.0).ceil().max(1.0) as usize)
    };
    view! {
        <div class="menu" on:mouseleave=move |_| close.run(())>
            {is_doc.then(|| view! {
                <div class="menu-info muted xs">{format!("{words} word{} · {minutes} min read", if words == 1 { "" } else { "s" })}</div>
                {can_edit.then(|| view! {
                    <div class="menu-row">
                        <span class="xs muted">"Width"</span>
                        <div class="seg mini">
                            {[("narrow", "Narrow"), ("normal", "Normal"), ("full", "Full")].into_iter().map(|(k, l)| view! {
                                <button class:active=move || { let w = width.get(); w == k || (w.is_empty() && k == "normal") } on:click=move |_| set_width.run(k.to_string())>{l}</button>
                            }).collect_view()}
                        </div>
                    </div>
                })}
                <div class="menu-sep"></div>
            })}
            {(is_doc && can_edit).then(|| view! {
                <button class="menu-item" on:click=convert><Icon name="refresh"/>{if kind == "live" { "Convert to structured page" } else { "Convert to live doc" }}</button>
            })}
            {(can_edit && kind != "database").then(|| view! { <button class="menu-item" on:click=move |_| { close.run(()); recorder.set(true); }><Icon name="video"/>"Record video message"</button> })}
            {ctx().ai_enabled_untracked().then(|| view! { <button class="menu-item" on:click=summarize><Icon name="sparkles"/>"Summarize with AI"</button> })}
            {
                let watching = RwSignal::new(f.watching);
                view! {
                    <button class="menu-item" on:click=move |_| {
                        let pid = id.get_value();
                        spawn(async move {
                            let r: serde_json::Value = api::post(&format!("/api/pages/{pid}/watch"), &json!({})).await?;
                            let on = r["watching"].as_bool().unwrap_or(false);
                            watching.set(on);
                            ctx().ok(if on { "Watching: you'll be notified about new versions and comments" } else { "Stopped watching this page" });
                            Ok(())
                        });
                    }><Icon name="bell"/>{move || if watching.get() { "Stop watching" } else { "Watch page" }}</button>
                }
            }
            <button class="menu-item" on:click=move |_| { close.run(()); panel.set(Panel::Tasks); }><Icon name="check"/>"Linked tasks"</button>
            <button class="menu-item" on:click=embed_link><Icon name="code"/>"Copy embed link"</button>
            {(kind == "database").then(|| view! {
                <button class="menu-item" title="For scripts: GET this URL with a personal API token (Settings → API tokens)" on:click=move |_| {
                    close.run(());
                    copy_text(&format!("{}/api/v1/databases/{}/rows", origin(), id.get_value()));
                    ctx().ok("Read API URL copied. Call it with a personal API token as Bearer.");
                }><Icon name="link"/>"Copy read API URL"</button>
            })}
            {is_doc.then(|| view! { <button class="menu-item" on:click=export_md><Icon name="file"/>"Export as Markdown"</button> })}
            {can_edit.then(|| view! {
                <button class="menu-item" on:click=move_to><Icon name="grid"/>"Move to space…"</button>
                <div class="menu-sep"></div>
                <button class="menu-item" on:click=archive><Icon name="archive"/>"Archive"</button>
                <button class="menu-item danger" on:click=delete><Icon name="trash"/>"Delete"</button>
            })}
        </div>
    }
}

pub fn download(name: &str, content: &str, mime: &str) {
    let arr = js_sys::Array::new();
    arr.push(&wasm_bindgen::JsValue::from_str(content));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    let Ok(blob) = web_sys::Blob::new_with_str_sequence_and_options(&arr, &opts) else { return };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else { return };
    use wasm_bindgen::JsCast;
    let a: web_sys::HtmlAnchorElement = document().create_element("a").unwrap().unchecked_into();
    a.set_href(&url);
    a.set_download(name);
    a.click();
    let _ = web_sys::Url::revoke_object_url(&url);
}

fn to_markdown(p: &PageFull) -> String {
    let mut out = format!("# {}\n\n", p.meta.title);
    let blocks = p.published.clone().filter(|_| p.meta.kind == "page").unwrap_or_else(|| p.blocks.clone());
    let nums = outline::numbering(&blocks);
    for (b, n) in blocks.iter().zip(nums) {
        let t = text::strip_html(&b.text);
        let line = match b.kind.as_str() {
            "h1" => format!("## {t}"),
            "h2" => format!("### {t}"),
            "h3" => format!("#### {t}"),
            "bullet" | "toggle" => format!("- {t}"),
            "numbered" => format!("{n}. {t}"),
            "todo" => format!("- [{}] {t}", if b.props["checked"].as_bool().unwrap_or(false) { "x" } else { " " }),
            "quote" => format!("> {t}"),
            "callout" => format!("> {} {t}", b.props["emoji"].as_str().unwrap_or("💡")),
            "code" => format!("```\n{t}\n```"),
            "divider" => "---".into(),
            "embed" => b.props["url"].as_str().unwrap_or("").to_string(),
            "image" | "video" => format!("[{}]", b.kind),
            "columns" | "column" => continue,
            _ => t,
        };
        // nested blocks: indented under their parent (columns don't add a level)
        let depth = outline::indent(b);
        let pad = "    ".repeat(depth.saturating_sub(column_levels(&blocks, b)));
        out.push_str(&pad);
        out.push_str(&line.replace('\n', &format!("\n{pad}")));
        out.push_str("\n\n");
    }
    out
}

/// How many of a block's ancestors are columns or column groups.
fn column_levels(blocks: &[Block], b: &Block) -> usize {
    let Some(i) = blocks.iter().position(|x| x.id == b.id) else { return 0 };
    let mut want = outline::indent(b);
    let mut n = 0;
    for x in blocks[..i].iter().rev() {
        if want == 0 {
            break;
        }
        let d = outline::indent(x);
        if d < want {
            if matches!(x.kind.as_str(), "columns" | "column") {
                n += 1;
            }
            want = d;
        }
    }
    n
}

#[component]
fn TasksPanel(page_id: String, on_close: Callback<()>) -> impl IntoView {
    let tasks = RwSignal::new(None::<Vec<TaskLink>>);
    leptos::task::spawn_local(async move {
        tasks.set(Some(api::get(&format!("/api/pages/{page_id}/tasks")).await.unwrap_or_default()));
    });
    view! {
        <div class="panel-head"><h3>"Linked tasks"</h3><button class="icon-btn" on:click=move |_| on_close.run(())><Icon name="x"/></button></div>
        <p class="muted sm">"Highlight text in the editor and choose ✅ to turn it into a task in a database or an external tracker."</p>
        {move || match tasks.get() {
            None => view! { <Skeleton kind="list" rows=3/> }.into_any(),
            Some(t) if t.is_empty() => view! { <div class="empty sm">"No tasks created from this page yet."</div> }.into_any(),
            Some(t) => t.into_iter().map(|t| view! {
                <div class="task-card">
                    <div class="row gap"><Icon name="check"/><b class="grow">{t.title.clone()}</b><span class="chip xs">{t.status.clone()}</span></div>
                    <blockquote class="muted sm">{t.quote.clone()}</blockquote>
                    <div class="row gap xs muted">
                        <span>{t.integration.clone()}</span><span>"·"</span><span>{ago(t.created_at)}</span>
                        {(!t.external_url.is_empty()).then(|| view! { <a href=t.external_url.clone() target="_blank">"Open ↗"</a> })}
                    </div>
                </div>
            }).collect_view().into_any(),
        }}
    }
}

#[component]
pub fn TaskModal(page_id: String, quote: String, on_close: Callback<()>, on_created: Callback<()>) -> impl IntoView {
    let title = RwSignal::new(quote.chars().take(80).collect::<String>());
    let dbs = RwSignal::new(Vec::<PageMeta>::new());
    let ints = RwSignal::new(Vec::<Integration>::new());
    let target = RwSignal::new(String::new());
    leptos::task::spawn_local(async move {
        let d: Vec<PageMeta> = api::get("/api/databases").await.unwrap_or_default();
        let i: Vec<Integration> = api::get("/api/integrations").await.unwrap_or_default();
        if target.get_untracked().is_empty() {
            if let Some(f) = d.first() {
                target.set(format!("db:{}", f.id));
            } else if let Some(f) = i.first() {
                target.set(format!("int:{}", f.id));
            }
        }
        dbs.set(d);
        ints.set(i);
    });
    let quote_s = StoredValue::new(quote.clone());
    let create = move |_| {
        let t = target.get_untracked();
        let (db_id, integration_id) = match t.split_once(':') {
            Some(("db", id)) => (Some(id.to_string()), None),
            Some(("int", id)) => (None, Some(id.to_string())),
            _ => (None, None),
        };
        let body = json!({ "page_id": page_id, "quote": quote_s.get_value(), "title": title.get_untracked(), "db_id": db_id, "integration_id": integration_id });
        spawn(async move {
            let t: TaskLink = api::post("/api/tasks", &body).await?;
            ctx().ok(format!("Task created in {}", t.integration));
            on_close.run(());
            on_created.run(());
            Ok(())
        });
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal" on:click=|ev| ev.stop_propagation()>
                <h3>"Create task from highlight"</h3>
                <blockquote class="quote">{quote}</blockquote>
                <label class="field">"Title"<input class="input" prop:value=move || title.get() on:input=move |ev| title.set(event_target_value(&ev))/></label>
                <label class="field">"Create in"
                    <select class="input" on:change=move |ev| target.set(event_target_value(&ev)) prop:value=move || target.get()>
                        <optgroup label="Codex databases">
                            {move || dbs.get().into_iter().map(|d| view! { <option value=format!("db:{}", d.id)>{format!("{} {}", page_icon(&d), d.title)}</option> }).collect_view()}
                        </optgroup>
                        <optgroup label="Connected tools">
                            {move || ints.get().into_iter().map(|i| view! { <option value=format!("int:{}", i.id)>{format!("{} ({})", i.name, i.kind)}</option> }).collect_view()}
                        </optgroup>
                    </select>
                </label>
                <div class="row gap end">
                    <button class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button>
                    <button class="btn primary" disabled=move || target.get().is_empty() || title.get().trim().is_empty() on:click=create>"Create task"</button>
                </div>
            </div>
        </div>
    }
}

/// Cover colours: (name, CSS background).
pub const COVER_GRADIENTS: [(&str, &str); 8] = [
    ("aurora", "linear-gradient(120deg,#7c5cff,#ec4899 55%,#f59e0b)"),
    ("ocean", "linear-gradient(120deg,#0ea5e9,#14b8a6)"),
    ("forest", "linear-gradient(120deg,#22c55e,#14532d)"),
    ("sunset", "linear-gradient(120deg,#f97316,#db2777)"),
    ("dusk", "linear-gradient(120deg,#1e1b4b,#7c3aed)"),
    ("sand", "linear-gradient(120deg,#fde68a,#f59e0b)"),
    ("slate", "linear-gradient(120deg,#334155,#64748b)"),
    ("rose", "linear-gradient(120deg,#fecdd3,#fb7185)"),
];

fn cover_gradient(name: &str) -> &'static str {
    COVER_GRADIENTS.iter().find(|g| g.0 == name).map(|g| g.1).unwrap_or(COVER_GRADIENTS[0].1)
}

/// Show open inline comments on the page: wrap the quoted text in a highlight when reading;
/// while editing (where the text must stay untouched) mark the block with a comment bubble.
fn mark_comment_threads(threads: &[(String, String, String)]) {
    use wasm_bindgen::JsCast;
    let Ok(old) = document().query_selector_all(".comment-bubble") else { return };
    for i in 0..old.length() {
        if let Some(n) = old.get(i).and_then(|n| n.dyn_into::<web_sys::Element>().ok()) {
            n.remove();
        }
    }
    // un-highlight threads that were resolved or deleted
    if let Ok(marks) = document().query_selector_all("mark.comment-hl") {
        for i in 0..marks.length() {
            let Some(m) = marks.get(i).and_then(|n| n.dyn_into::<web_sys::Element>().ok()) else { continue };
            let id = m.get_attribute("data-thread").unwrap_or_default();
            if !threads.iter().any(|t| t.0 == id) {
                if let Some(parent) = m.parent_node() {
                    while let Some(child) = m.first_child() {
                        let _ = parent.insert_before(&child, Some(&m));
                    }
                    let _ = parent.remove_child(&m);
                    parent.normalize();
                }
            }
        }
    }
    for (cid, block, quote) in threads {
        let Some(blk) = document().get_element_by_id(&format!("b-{block}")) else { continue };
        let editing = blk.closest(".doc.editing").ok().flatten().is_some();
        if editing {
            if let Ok(b) = document().create_element("button") {
                b.set_class_name("comment-bubble");
                let _ = b.set_attribute("data-thread", cid);
                let _ = b.set_attribute("contenteditable", "false");
                let _ = b.set_attribute("aria-label", "Open comment");
                b.set_text_content(Some("💬"));
                let _ = blk.append_child(&b);
            }
            continue;
        }
        if quote.trim().is_empty() || blk.query_selector(&format!("[data-thread='{cid}']")).ok().flatten().is_some() {
            continue;
        }
        highlight_text(&blk, quote.trim(), cid);
    }
}

/// Wrap the first occurrence of `quote` inside `root` (within one text node) in a mark.
fn highlight_text(root: &web_sys::Element, quote: &str, cid: &str) {
    use wasm_bindgen::JsCast;
    let Ok(walker) = document().create_tree_walker_with_what_to_show(root, 4 /* SHOW_TEXT */) else { return };
    while let Ok(Some(node)) = walker.next_node() {
        let Ok(text) = node.clone().dyn_into::<web_sys::Text>() else { continue };
        let content = text.data();
        let Some(at) = content.find(quote) else { continue };
        let start = content[..at].encode_utf16().count() as u32;
        let len = quote.encode_utf16().count() as u32;
        let Ok(range) = document().create_range() else { return };
        if range.set_start(&text, start).is_err() || range.set_end(&text, start + len).is_err() {
            return;
        }
        if let Ok(mark) = document().create_element("mark") {
            mark.set_class_name("comment-hl");
            let _ = mark.set_attribute("data-thread", cid);
            let _ = mark.set_attribute("title", "Open comment");
            let _ = range.surround_contents(&mark);
        }
        return;
    }
}
