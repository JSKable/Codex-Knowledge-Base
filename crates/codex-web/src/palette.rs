use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;

#[derive(Clone, PartialEq)]
struct Item {
    /// an emoji (page icons), or "i:<name>" for one of the app's line icons
    icon: String,
    title: String,
    sub: String,
    href: String,
}

#[component]
pub fn Palette() -> impl IntoView {
    let c = ctx();
    api::store_set("codex.tried.search", "1");
    let q = RwSignal::new(String::new());
    let hits = RwSignal::new(Vec::<SearchHit>::new());
    let sel = RwSignal::new(0usize);
    let seq = StoredValue::new(0u32);
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = input.get() {
            let _ = i.focus();
        }
    });
    Effect::new(move |_| {
        let text = q.get();
        sel.set(0);
        seq.update_value(|s| *s += 1);
        let my = seq.get_value();
        if text.trim().len() < 2 {
            hits.set(vec![]);
            return;
        }
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(140).await;
            if seq.get_value() != my {
                return;
            }
            if let Ok(h) = api::get::<Vec<SearchHit>>(&format!("/api/search?q={}", api::enc(&text))).await {
                if seq.get_value() == my {
                    hits.set(h);
                }
            }
        });
    });
    let items = Memo::new(move |_| {
        let text = q.get();
        let mut v: Vec<Item> = vec![];
        if !text.trim().is_empty() && c.ai_enabled() {
            v.push(Item { icon: "i:sparkles".into(), title: format!("Ask AI: “{}”", text.trim()), sub: "Answer from your knowledge base".into(), href: format!("#/ai?q={}", api::enc(text.trim())) });
        }
        for h in hits.get().into_iter().take(8) {
            v.push(Item { icon: kind_icon(&h.kind).into(), title: h.title, sub: format!("{} · {}", h.space_name, h.snippet), href: format!("#/page/{}", h.page_id) });
        }
        if !text.trim().is_empty() {
            v.push(Item { icon: "i:search".into(), title: format!("See all results for “{}”", text.trim()), sub: "Full search with filters".into(), href: format!("#/search?q={}", api::enc(text.trim())) });
        } else {
            for r in recent_searches().into_iter().take(4) {
                v.push(Item { icon: "i:history".into(), title: r.clone(), sub: "Recent search".into(), href: format!("#/search?q={}", api::enc(&r)) });
            }
            let ai = c.ai_enabled();
            for (i, t, h) in [("i:home", "Go to Home", "#/"), ("i:grid", "Open Portal", "#/portal"), ("i:sparkles", "Ask AI", "#/ai"), ("i:book", "Glossary", "#/glossary"), ("i:sliders", "Settings", "#/settings")] {
                if h == "#/ai" && !ai {
                    continue;
                }
                v.push(Item { icon: i.into(), title: t.into(), sub: String::new(), href: h.into() });
            }
            for s in c.spaces.get() {
                v.push(Item { icon: s.icon.clone(), title: s.name.clone(), sub: "Space".into(), href: format!("#/space/{}", s.id) });
            }
        }
        v
    });
    let go = move |href: String| {
        c.palette.set(false);
        navigate(&href);
    };
    view! {
        <div class="modal-backdrop top" on:click=move |_| c.palette.set(false)>
            <div class="palette" on:click=|ev| ev.stop_propagation()>
                <div class="palette-input">
                    <Icon name="search" size=18/>
                    <input node_ref=input placeholder="Search pages, whiteboards, databases… or ask a question" prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            let n = items.get_untracked().len();
                            match ev.key().as_str() {
                                "ArrowDown" => { ev.prevent_default(); sel.update(|s| *s = (*s + 1).min(n.saturating_sub(1))); }
                                "ArrowUp" => { ev.prevent_default(); sel.update(|s| *s = s.saturating_sub(1)); }
                                "Enter" => { if let Some(it) = items.get_untracked().get(sel.get_untracked()) { go(it.href.clone()); } }
                                _ => {}
                            }
                        }/>
                    <kbd>"esc"</kbd>
                </div>
                <div class="palette-results">
                    {move || items.get().into_iter().enumerate().map(|(i, it)| {
                        let href = it.href.clone();
                        view! {
                            <button class="palette-item" class:selected=move || sel.get() == i on:mouseenter=move |_| sel.set(i) on:click=move |_| go(href.clone())>
                                <span class="palette-icon" aria-hidden="true">{match it.icon.strip_prefix("i:") { Some(n) => view! { <Icon name=n.to_string() size=17/> }.into_any(), None => it.icon.clone().into_any() }}</span>
                                <span class="grow min0">
                                    <div class="truncate">{it.title.clone()}</div>
                                    {(!it.sub.is_empty()).then(|| view! { <div class="muted xs truncate">{it.sub.clone()}</div> })}
                                </span>
                            </button>
                        }
                    }).collect_view()}
                </div>
                <div class="palette-foot muted xs">"↑↓ to navigate · ↵ to open · Hybrid keyword + semantic search across pages, rows, comments and attachments"</div>
            </div>
        </div>
    }
}

const RECENT_KEY: &str = "codex.search.recent";

pub fn recent_searches() -> Vec<String> {
    api::store_get(RECENT_KEY).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn remember_search(q: &str) {
    let q = q.trim();
    if q.chars().count() < 2 {
        return;
    }
    let mut v = recent_searches();
    v.retain(|x| !x.eq_ignore_ascii_case(q));
    v.insert(0, q.to_string());
    v.truncate(8);
    api::store_set(RECENT_KEY, &serde_json::to_string(&v).unwrap_or_default());
}

#[component]
pub fn SearchPage(q: String) -> impl IntoView {
    let c = ctx();
    let query = RwSignal::new(q.clone());
    let typed = RwSignal::new(q);
    let space = RwSignal::new(String::new());
    let kind = RwSignal::new(String::new());
    let label = RwSignal::new(String::new());
    let author = RwSignal::new(String::new());
    let days = RwSignal::new(String::new());
    let labels = RwSignal::new(Vec::<(String, i64)>::new());
    let hits = RwSignal::new(None::<Vec<SearchHit>>);
    let sel = RwSignal::new(0usize);
    let recent = RwSignal::new(recent_searches());
    let preview = RwSignal::new(None::<PageFull>);
    let seq = StoredValue::new(0u32);
    let input = NodeRef::<leptos::html::Input>::new();
    leptos::task::spawn_local(async move {
        if let Ok(l) = api::get::<Vec<(String, i64)>>("/api/labels").await {
            labels.set(l);
        }
    });
    Effect::new(move |_| {
        if let Some(i) = input.get() {
            let _ = i.focus();
        }
    });
    // search as you type, a moment after the typing stops
    Effect::new(move |_| {
        let t = typed.get();
        seq.update_value(|s| *s += 1);
        let my = seq.get_value();
        set_timeout(
            move || {
                if seq.try_get_value() == Some(my) {
                    query.set(t);
                }
            },
            std::time::Duration::from_millis(250),
        );
    });
    Effect::new(move |_| {
        let (q, s, k, l, au, d) = (query.get(), space.get(), kind.get(), label.get(), author.get(), days.get());
        if q.trim().is_empty() && l.is_empty() && au.is_empty() {
            hits.set(Some(vec![]));
            return;
        }
        leptos::task::spawn_local(async move {
            let url = format!("/api/search?q={}&space={}&kind={}&label={}&author={}&days={}", api::enc(&q), s, k, api::enc(&l), api::enc(&au), d);
            match api::get::<Vec<SearchHit>>(&url).await {
                Ok(h) => {
                    if !h.is_empty() && !q.trim().is_empty() {
                        remember_search(&q);
                    }
                    sel.set(0);
                    let _ = hits.try_set(Some(h));
                }
                Err(e) => c.err(e),
            }
        });
    });
    // preview of the highlighted result
    let pseq = StoredValue::new(0u32);
    Effect::new(move |_| {
        let Some(h) = hits.with(|h| h.as_ref().and_then(|v| v.get(sel.get()).cloned())) else {
            preview.set(None);
            return;
        };
        pseq.update_value(|s| *s += 1);
        let my = pseq.get_value();
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(120).await;
            if pseq.try_get_value() != Some(my) {
                return;
            }
            let p = api::get::<PageFull>(&format!("/api/pages/{}", h.page_id)).await.ok();
            if pseq.try_get_value() == Some(my) {
                preview.set(p);
            }
        });
    });
    let open = move |i: usize| {
        if let Some(h) = hits.get_untracked().and_then(|v| v.get(i).cloned()) {
            remember_search(&query.get_untracked());
            navigate(&format!("/page/{}", h.page_id));
        }
    };
    let on_key = move |ev: leptos::ev::KeyboardEvent| {
        let n = hits.with_untracked(|h| h.as_ref().map(|v| v.len()).unwrap_or(0));
        let step = |d: i32| {
            sel.update(|s| *s = (*s as i32 + d).clamp(0, n.saturating_sub(1) as i32) as usize);
            request_animation_frame(|| {
                if let Some(e) = document().query_selector(".result.selected").ok().flatten() {
                    let o = web_sys::ScrollIntoViewOptions::new();
                    o.set_block(web_sys::ScrollLogicalPosition::Nearest);
                    e.scroll_into_view_with_scroll_into_view_options(&o);
                }
            });
        };
        match ev.key().as_str() {
            "ArrowDown" => {
                ev.prevent_default();
                step(1);
            }
            "ArrowUp" => {
                ev.prevent_default();
                step(-1);
            }
            "Enter" => {
                // the first Enter searches straight away; once results show, it opens the highlighted one
                if typed.get_untracked() != query.get_untracked() {
                    query.set(typed.get_untracked());
                } else if n > 0 {
                    open(sel.get_untracked());
                }
            }
            "Escape" => typed.set(String::new()),
            _ => {}
        }
    };
    let filtered = move || !space.get().is_empty() || !kind.get().is_empty() || !label.get().is_empty() || !author.get().is_empty() || !days.get().is_empty();
    view! {
        <div class="page-wrap wide search-page">
            <h1>"Search"</h1>
            <div class="search-bar">
                <Icon name="search" size=18/>
                <input node_ref=input class="grow" placeholder="Search everything…" aria-label="Search" aria-controls="search-results"
                    prop:value=move || typed.get() on:input=move |ev| typed.set(event_target_value(&ev)) on:keydown=on_key/>
                <Show when=move || c.ai_enabled()>
                    <a class="btn sm" href=move || format!("#/ai?q={}", api::enc(&typed.get()))><Icon name="sparkles"/>"Ask AI instead"</a>
                </Show>
            </div>
            <div class="row gap wrap filter-row">
                <select class="input sm" aria-label="Space" on:change=move |ev| space.set(event_target_value(&ev)) prop:value=move || space.get()>
                    <option value="">"All spaces"</option>
                    {move || c.spaces.get().into_iter().map(|s| view! { <option value=s.id.clone()>{s.name.clone()}</option> }).collect_view()}
                </select>
                <select class="input sm" aria-label="Type" on:change=move |ev| kind.set(event_target_value(&ev)) prop:value=move || kind.get()>
                    <option value="">"All types"</option>
                    {["page", "live", "whiteboard", "database"].into_iter().map(|k| view! { <option value=k>{kind_label(k)}</option> }).collect_view()}
                </select>
                <select class="input sm" aria-label="Author" on:change=move |ev| author.set(event_target_value(&ev)) prop:value=move || author.get()>
                    <option value="">"Anyone"</option>
                    {move || c.users.get().into_iter().map(|u| view! { <option value=u.id.clone()>{u.name.clone()}</option> }).collect_view()}
                </select>
                <select class="input sm" aria-label="Changed" on:change=move |ev| days.set(event_target_value(&ev)) prop:value=move || days.get()>
                    <option value="">"Any time"</option>
                    <option value="1">"Past day"</option>
                    <option value="7">"Past week"</option>
                    <option value="30">"Past month"</option>
                    <option value="365">"Past year"</option>
                </select>
                <Show when=move || !labels.get().is_empty()>
                    <select class="input sm" aria-label="Label" prop:value=move || label.get() on:change=move |ev| label.set(event_target_value(&ev))>
                        <option value="">"All labels"</option>
                        {move || labels.get().into_iter().map(|(l, n)| view! { <option value=l.clone()>{format!("#{l} ({n})")}</option> }).collect_view()}
                    </select>
                </Show>
                <Show when=filtered>
                    <button class="btn xs ghost" on:click=move |_| { space.set(String::new()); kind.set(String::new()); label.set(String::new()); author.set(String::new()); days.set(String::new()); }>"Clear filters"</button>
                </Show>
            </div>
            <Show when=move || typed.get().trim().is_empty() && !recent.get().is_empty()>
                <div class="recent-searches">
                    <span class="muted sm">"Recent"</span>
                    {move || recent.get().into_iter().map(|r| { let r2 = r.clone(); view! {
                        <button class="chip recent-chip" on:click=move |_| { typed.set(r2.clone()); query.set(r2.clone()); }><Icon name="history" size=12/>{r}</button>
                    } }).collect_view()}
                    <button class="btn xs ghost" on:click=move |_| { api::store_del(RECENT_KEY); recent.set(vec![]); }>"Clear"</button>
                </div>
            </Show>
            <div class="search-layout">
                <div class="results" id="search-results" role="listbox" aria-label="Results">
                    {move || match hits.get() {
                        None => view! { <Skeleton kind="list" rows=4/> }.into_any(),
                        Some(h) if h.is_empty() && query.get().trim().is_empty() && !filtered() => view! {
                            <div class="empty">"Type to search pages, whiteboards, databases, comments and attachments. Use ↑ ↓ to move through results and ↵ to open."</div>
                        }.into_any(),
                        Some(h) if h.is_empty() => view! { <div class="empty">"Nothing matches — try different words, fewer filters, or ask AI."</div> }.into_any(),
                        Some(h) => h.into_iter().enumerate().map(|(i, h)| view! {
                            <a class="result" class:selected=move || sel.get() == i role="option" aria-selected=move || (sel.get() == i).to_string()
                                href=format!("#/page/{}", h.page_id) on:mouseenter=move |_| sel.set(i) on:click=move |_| remember_search(&query.get_untracked())>
                                <div class="row gap">
                                    <span>{kind_icon(&h.kind)}</span>
                                    <span class="result-title">{highlight(&h.title, &query.get_untracked())}</span>
                                    {(!h.space_name.is_empty()).then(|| view! { <span class="chip xs">{h.space_name.clone()}</span> })}
                                    {(h.source != "page" && h.source != "label").then(|| view! { <span class="chip xs accent">{"match in "}{h.source.clone()}</span> })}
                                </div>
                                <div class="muted sm snippet">{highlight(&h.snippet, &query.get_untracked())}</div>
                                <div class="row gap muted xs">
                                    {(h.updated_at > 0).then(|| view! { <span>{format!("Edited {}{}", ago(h.updated_at), if h.updated_by_name.is_empty() { String::new() } else { format!(" by {}", h.updated_by_name) })}</span> })}
                                    {h.labels.iter().map(|l| view! { <span class="label sm">"#"{l.clone()}</span> }).collect_view()}
                                </div>
                            </a>
                        }).collect_view().into_any(),
                    }}
                </div>
                <aside class="search-preview" aria-label="Preview">
                    {move || match preview.get() {
                        None => view! { <div class="muted sm preview-empty">"Highlight a result to preview it here."</div> }.into_any(),
                        Some(p) => {
                            let href = format!("#/page/{}", p.meta.id);
                            let blocks: Vec<Block> = p.blocks.iter().take(40).cloned().collect();
                            let rich = matches!(p.meta.kind.as_str(), "page" | "live") && !blocks.is_empty();
                            view! {
                                <div class="preview-head">
                                    <div class="muted xs">{format!("{} {} · {}", p.space.icon, p.space.name, kind_label(&p.meta.kind))}</div>
                                    <h3>{format!("{} {}", page_icon(&p.meta), p.meta.title)}</h3>
                                    <div class="muted xs">{format!("By {} · edited {} by {}", p.author_name, ago(p.meta.updated_at), p.editor_name)}</div>
                                    <a class="btn xs primary" href=href>"Open"<kbd>"↵"</kbd></a>
                                </div>
                                <div class="preview-body">
                                    {if rich {
                                        view! { <crate::blocks_view::BlocksView blocks=blocks/> }.into_any()
                                    } else {
                                        let snippet = hits.get_untracked().and_then(|v| v.get(sel.get_untracked()).map(|h| h.snippet.clone())).unwrap_or_default();
                                        view! { <p class="muted">{snippet}</p> }.into_any()
                                    }}
                                </div>
                            }.into_any()
                        }
                    }}
                </aside>
            </div>
        </div>
    }
}

/// The text with every query word wrapped in <mark>, matched case-insensitively.
pub fn highlight(text: &str, q: &str) -> AnyView {
    let words: Vec<String> = q.split_whitespace().filter(|w| w.chars().count() > 1).map(str::to_lowercase).collect();
    if words.is_empty() {
        return text.to_string().into_any();
    }
    let mut parts: Vec<AnyView> = vec![];
    let mut rest = text;
    loop {
        let next = words.iter().filter_map(|w| codex_core::text::find_ignore_case(rest, w)).min_by_key(|m| m.0);
        let Some((a, b)) = next else { break };
        if b <= a {
            break;
        }
        parts.push(rest[..a].to_string().into_any());
        parts.push(view! { <mark>{rest[a..b].to_string()}</mark> }.into_any());
        rest = &rest[b..];
    }
    parts.push(rest.to_string().into_any());
    parts.into_iter().collect_view().into_any()
}
